//! ABCI app the node calls: five sockets, or the in-process connections.
//!
//! `waiter`, `content_waiter`, and the begin-block height stay here. A local call
//! that only forwarded the ABCI request would drop `broadcast_tx_commit`.

use std::sync::{Arc, Mutex, MutexGuard};

use eld_abci_app::storage::hybrid_storage::HybridStorage;
use eld_tendermint_abci::SocketClient;
use eld_tendermint_consensus::SummaryQuery;
use eld_tendermint_crypto::sum;
use eld_tendermint_proto::abci::{
    RequestBeginBlock, RequestCheckTx, RequestDeliverTx, RequestEndBlock, RequestInfo,
    RequestInitChain, RequestQuery, RequestRestoreAppState, ResponseBeginBlock, ResponseCheckTx,
    ResponseCommit, ResponseDeliverTx, ResponseEndBlock, ResponseInfo, ResponseInitChain,
    ResponseQuery, ResponseRestoreAppState,
};
use eld_tendermint_proto::content::message::Sum as ContentSum;
use eld_tendermint_state::{Error as StateError, TM_CORE_SEMVER};
use eld_tendermint_types::BLOCK_PROTOCOL;

use crate::content_wait::{ContentReply, ContentWaitKey, ContentWaiter};
use crate::local_app::LocalAbciApp;
use crate::wait::{DeliveredTx, TxWaiter};

/// In-process app. Both connections use the `HybridStorage` `eld-node` opens.
type LocalApp = LocalAbciApp<HybridStorage, HybridStorage>;

struct SharedSockets {
    query: Mutex<SocketClient>,
    mempool: Mutex<SocketClient>,
    consensus: Mutex<SocketClient>,
    content: Mutex<SocketClient>,
    /// Snapshot connection. First request during restore is `RestoreAppState`.
    snapshot: Mutex<SocketClient>,
}

enum Backend {
    Remote(SharedSockets),
    Local(Arc<LocalApp>),
}

struct Shared {
    backend: Backend,
    waiter: Arc<TxWaiter>,
    content_waiter: Arc<ContentWaiter>,
    /// Height from the latest `BeginBlock` header. `DeliverTx` reports this height.
    height: Mutex<i64>,
}

/// Query, mempool, consensus, and content sockets. Consensus and the mempool each hold a clone.
#[derive(Clone)]
pub struct AbciApp {
    shared: Arc<Shared>,
}

impl AbciApp {
    /// Socket clients. This is the path `eld-tendermint start` dials.
    pub(crate) fn new_remote(
        query: SocketClient,
        snapshot: SocketClient,
        mempool: SocketClient,
        consensus: SocketClient,
        content: SocketClient,
    ) -> Self {
        Self::from_backend(Backend::Remote(SharedSockets {
            query: Mutex::new(query),
            snapshot: Mutex::new(snapshot),
            mempool: Mutex::new(mempool),
            consensus: Mutex::new(consensus),
            content: Mutex::new(content),
        }))
    }

    /// In-process connections. Startup does not call this yet.
    #[allow(dead_code)] // `eld-tendermint start` dials `new_remote` until `--local-app`
    pub(crate) fn new_local(local: Arc<LocalApp>) -> Self {
        Self::from_backend(Backend::Local(local))
    }

    fn from_backend(backend: Backend) -> Self {
        Self {
            shared: Arc::new(Shared {
                backend,
                waiter: Arc::new(TxWaiter::new()),
                content_waiter: Arc::new(ContentWaiter::new()),
                height: Mutex::new(0),
            }),
        }
    }

    pub(crate) fn waiter(&self) -> Arc<TxWaiter> {
        Arc::clone(&self.shared.waiter)
    }

    pub(crate) fn content_waiter(&self) -> Arc<ContentWaiter> {
        Arc::clone(&self.shared.content_waiter)
    }

    pub(crate) fn init_chain(
        &self,
        request: RequestInitChain,
    ) -> Result<ResponseInitChain, StateError> {
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.consensus)
                .init_chain(request)
                .map_err(abci_err),
            Backend::Local(local) => local.init_chain(request).map_err(local_state_err),
        }
    }

    /// `QuerySync`. Height `0` is passed through; the app treats it as latest.
    ///
    /// # Errors
    ///
    /// Returns the socket error. The RPC layer turns that into an internal error.
    pub(crate) fn query(
        &self,
        request: RequestQuery,
    ) -> Result<ResponseQuery, eld_tendermint_abci::Error> {
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.query).query(request),
            Backend::Local(local) => local.query(request).map_err(local_abci_err),
        }
    }

    /// `InfoSync` on the query socket. Same connection Go uses for `ABCIInfo`.
    ///
    /// # Errors
    ///
    /// Returns the socket error. The RPC layer turns that into an internal error.
    pub(crate) fn info(&self) -> Result<ResponseInfo, eld_tendermint_abci::Error> {
        let request = info_request();
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.query).info(request),
            Backend::Local(local) => local.info(request).map_err(local_abci_err),
        }
    }

    /// `RestoreAppStateSync` on the snapshot socket from [`crate::node::connect_app`].
    ///
    /// # Errors
    ///
    /// Returns the socket error from the ABCI client.
    pub(crate) fn restore_app_state(
        &self,
        request: RequestRestoreAppState,
    ) -> Result<ResponseRestoreAppState, eld_tendermint_abci::Error> {
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.snapshot).restore_app_state(request),
            Backend::Local(local) => local.restore_app_state(request).map_err(local_abci_err),
        }
    }
}

impl SummaryQuery for AbciApp {
    fn query(&self, request: RequestQuery) -> Result<ResponseQuery, String> {
        AbciApp::query(self, request).map_err(|err| err.to_string())
    }
}

impl eld_tendermint_consensus::CapacitySummary for AbciApp {
    fn capacity_proof_summary(&self, height: i64) -> Option<Vec<u8>> {
        match eld_tendermint_content::App::capacity_proof_summary(self, height) {
            Ok(summary) => summary,
            Err(err) => {
                let err = err.to_string();
                eld_tendermint_types::log_line(
                    eld_tendermint_types::Level::Error,
                    "consensus",
                    "capacity proof summary was not read",
                    &[("err", err.as_str())],
                );
                None
            }
        }
    }
}

/// `proxy.RequestInfo`: core `0.34.24`, block protocol 11, p2p protocol 8.
pub(crate) fn info_request() -> RequestInfo {
    RequestInfo {
        version: TM_CORE_SEMVER.to_owned(),
        block_version: BLOCK_PROTOCOL,
        p2p_version: 8,
    }
}

impl eld_tendermint_mempool::App for AbciApp {
    fn check_tx(&mut self, request: RequestCheckTx) -> ResponseCheckTx {
        match &self.shared.backend {
            Backend::Remote(sockets) => match lock(&sockets.mempool).check_tx(request) {
                Ok(response) => response,
                Err(err) => ResponseCheckTx {
                    code: 1,
                    log: err.to_string(),
                    ..ResponseCheckTx::default()
                },
            },
            Backend::Local(local) => match local.check_tx(request) {
                Ok(response) => response,
                Err(err) => ResponseCheckTx {
                    code: 1,
                    log: err.to_string(),
                    ..ResponseCheckTx::default()
                },
            },
        }
    }
}

impl eld_tendermint_content::App for AbciApp {
    fn handle_content_push(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::ContentPush,
    ) -> Result<eld_tendermint_proto::content::ContentPushAck, eld_tendermint_content::Error> {
        match forward_content(self, peer_id, ContentSum::ContentPush(msg))? {
            Some(ContentSum::ContentPushAck(ack)) => Ok(ack),
            _ => Err(content_rejected("content reply was not a receipt")),
        }
    }

    fn handle_content_request(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::ContentRequest,
    ) -> Result<Option<eld_tendermint_proto::content::ContentResponse>, eld_tendermint_content::Error>
    {
        match forward_content(self, peer_id, ContentSum::ContentRequest(msg))? {
            None => Ok(None),
            Some(ContentSum::ContentResponse(response)) => Ok(Some(response)),
            _ => Err(content_rejected("content reply was not a blob")),
        }
    }

    fn handle_capacity_challenge(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::CapacityChallenge,
    ) -> Result<
        eld_tendermint_proto::content::CapacityChallengeResponse,
        eld_tendermint_content::Error,
    > {
        match forward_content(self, peer_id, ContentSum::CapacityChallenge(msg))? {
            Some(ContentSum::CapacityChallengeResponse(response)) => Ok(response),
            _ => Err(content_rejected("content reply was not a proof")),
        }
    }

    fn handle_content_push_ack(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::ContentPushAck,
    ) -> Result<(), eld_tendermint_content::Error> {
        let request_id = msg.request_id;
        let provider = msg.provider.clone();
        forward_content(self, peer_id, ContentSum::ContentPushAck(msg))?;
        self.shared.content_waiter.notify(
            ContentWaitKey::Request(request_id),
            ContentReply::Ack { provider },
        );
        Ok(())
    }

    fn handle_content_response(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::ContentResponse,
    ) -> Result<(), eld_tendermint_content::Error> {
        let request_id = msg.request_id;
        let bytes = msg.blob.clone();
        forward_content(self, peer_id, ContentSum::ContentResponse(msg))?;
        self.shared.content_waiter.notify(
            ContentWaitKey::Request(request_id),
            ContentReply::Blob { bytes },
        );
        Ok(())
    }

    fn handle_capacity_challenge_response(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::CapacityChallengeResponse,
    ) -> Result<(), eld_tendermint_content::Error> {
        crate::challenge_response::verify_provider_signature(&msg).map_err(content_rejected)?;
        let challenge_id = msg.challenge_id.clone();
        forward_content(self, peer_id, ContentSum::CapacityChallengeResponse(msg))?;
        self.shared.content_waiter.notify(
            ContentWaitKey::Challenge(challenge_id.clone()),
            ContentReply::Proof { challenge_id },
        );
        Ok(())
    }

    fn handle_announce(
        &self,
        peer_id: &str,
        msg: eld_tendermint_proto::content::Announce,
    ) -> Result<(), eld_tendermint_content::Error> {
        forward_content(self, peer_id, ContentSum::Announce(msg)).map(|_| ())
    }

    fn capacity_proof_summary(
        &self,
        height: i64,
    ) -> Result<Option<Vec<u8>>, eld_tendermint_content::Error> {
        match forward_content(
            self,
            "",
            ContentSum::CapacityProofSummaryQuery(
                eld_tendermint_proto::content::CapacityProofSummaryQuery { height },
            ),
        )? {
            Some(ContentSum::CapacityProofSummary(body)) if !body.summary.is_empty() => {
                Ok(Some(body.summary))
            }
            Some(ContentSum::CapacityProofSummary(_)) | None => Ok(None),
            _ => Err(content_rejected("content reply was not a summary")),
        }
    }
}

fn forward_content(
    app: &AbciApp,
    peer_id: &str,
    sum: ContentSum,
) -> Result<Option<ContentSum>, eld_tendermint_content::Error> {
    let message = eld_tendermint_proto::content::Message { sum: Some(sum) };
    match &app.shared.backend {
        Backend::Remote(sockets) => {
            let response = lock(&sockets.content)
                .content_call(peer_id, message)
                .map_err(|err| content_rejected(err.to_string()))?;
            Ok(response.message.and_then(|message| message.sum))
        }
        Backend::Local(local) => local
            .content(peer_id, message)
            .map_err(|err| content_rejected(err.to_string())),
    }
}

fn content_rejected(reason: impl Into<String>) -> eld_tendermint_content::Error {
    eld_tendermint_content::Error::Rejected {
        reason: reason.into(),
    }
}

impl eld_tendermint_state::App for AbciApp {
    fn begin_block(
        &mut self,
        request: RequestBeginBlock,
    ) -> Result<ResponseBeginBlock, StateError> {
        if let Some(header) = &request.header {
            *lock_height(&self.shared.height) = header.height;
        }
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.consensus)
                .begin_block(request)
                .map_err(abci_err),
            Backend::Local(local) => local.begin_block(request).map_err(local_state_err),
        }
    }

    fn deliver_tx(&mut self, request: RequestDeliverTx) -> Result<ResponseDeliverTx, StateError> {
        let hash = sum(request.tx.as_ref());
        let response = match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.consensus)
                .deliver_tx(request)
                .map_err(abci_err)?,
            Backend::Local(local) => local.deliver_tx(request).map_err(local_state_err)?,
        };
        let height = *lock_height(&self.shared.height);
        self.shared.waiter.notify(
            hash,
            DeliveredTx {
                height,
                response: response.clone(),
            },
        );
        Ok(response)
    }

    fn end_block(&mut self, request: RequestEndBlock) -> Result<ResponseEndBlock, StateError> {
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.consensus)
                .end_block(request)
                .map_err(abci_err),
            Backend::Local(local) => local.end_block(request).map_err(local_state_err),
        }
    }

    fn commit(&mut self) -> Result<ResponseCommit, StateError> {
        match &self.shared.backend {
            Backend::Remote(sockets) => lock(&sockets.consensus).commit().map_err(abci_err),
            Backend::Local(local) => local.commit().map_err(local_state_err),
        }
    }
}

fn abci_err(err: eld_tendermint_abci::Error) -> StateError {
    StateError::Abci(err.to_string())
}

fn local_state_err(err: crate::error::Error) -> StateError {
    StateError::Abci(err.to_string())
}

fn local_abci_err(err: crate::error::Error) -> eld_tendermint_abci::Error {
    eld_tendermint_abci::Error::Exception(err.to_string())
}

fn lock(client: &Mutex<SocketClient>) -> MutexGuard<'_, SocketClient> {
    client.lock().unwrap_or_else(|err| err.into_inner())
}

fn lock_height(height: &Mutex<i64>) -> MutexGuard<'_, i64> {
    height.lock().unwrap_or_else(|err| err.into_inner())
}
