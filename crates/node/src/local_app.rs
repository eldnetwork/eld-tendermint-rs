//! In-process ABCI app. Calls the connection methods on a private runtime.
//!
//! The node speaks `eld_tendermint_proto`. The connections speak `abci` types from
//! the vendored 0.23 proto. Those are the same field numbers, so each call encodes
//! one message and decodes it as the other type. `RequestContent.message` is a
//! nested content message here and raw bytes on the app, so [`LocalAbciApp::content`]
//! encodes that message itself.
//!
//! `eld-tendermint start` dials the socket client unless `ELD_ABCI_APP=local`.
//! [`crate::local_start`] builds this wrapper and [`crate::app::AbciApp`] calls it.

use std::sync::{Arc, Mutex};

use abci::async_api::{Consensus, Content, Info, Mempool, Snapshot};
use eld_abci_app::abci_interface::consensus::ConsensusConnection;
use eld_abci_app::abci_interface::content::{ContentConnection, ContentTempStorage};
use eld_abci_app::abci_interface::info::InfoConnection;
use eld_abci_app::abci_interface::mempool::MempoolConnection;
use eld_abci_app::abci_interface::snapshot::SnapshotConnection;
use eld_abci_app::abci_interface::{AbciConnections, build_abci_connections};
use eld_abci_app::storage::traits::ConsensusConnectionStorage;
use eld_tendermint_proto::abci::{
    RequestBeginBlock, RequestCheckTx, RequestDeliverTx, RequestEndBlock, RequestInfo,
    RequestInitChain, RequestQuery, RequestRestoreAppState, ResponseBeginBlock, ResponseCheckTx,
    ResponseCommit, ResponseDeliverTx, ResponseEndBlock, ResponseInfo, ResponseInitChain,
    ResponseQuery, ResponseRestoreAppState,
};
use eld_tendermint_proto::content::Message as ContentMessage;
use eld_tendermint_proto::content::message::Sum as ContentSum;
use prost::Message as NodeMessage;
use prost010::Message as AppMessage;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use crate::error::{Error, fail};

/// Five ABCI connections plus the runtime that drives their async methods.
pub(crate) struct LocalAbciApp<S, C>
where
    S: ConsensusConnectionStorage + 'static,
    C: ContentTempStorage + 'static,
{
    consensus: Arc<ConsensusConnection<S>>,
    mempool: Arc<MempoolConnection<S>>,
    info: Arc<InfoConnection<S>>,
    snapshot: Arc<SnapshotConnection<S>>,
    content: Arc<ContentConnection<C>>,
    /// Fires after the first commit whose block height is greater than zero.
    /// First-commit signal. `start` keeps it for the one-block test.
    /// `ELD_ABCI_APP=local` gives it to `after_first_commit` and stores nothing here.
    #[allow(dead_code)]
    ready: Mutex<Option<oneshot::Receiver<()>>>,
    runtime: Runtime,
}

impl<S, C> LocalAbciApp<S, C>
where
    S: ConsensusConnectionStorage + 'static,
    C: ContentTempStorage + 'static,
{
    /// Build the connections, then own a runtime that can `block_on` them.
    ///
    /// The one-block test calls this. `ELD_ABCI_APP=local` uses
    /// [`Self::from_connections`] after it has loaded config and capacity.
    ///
    /// # Errors
    ///
    /// Returns the connection builder's error, or a runtime that did not start.
    #[allow(dead_code)]
    pub(crate) fn start(
        ctx: eld_abci_app::abci_interface::AbciConnectionsContext<S, C>,
    ) -> Result<Self, Error> {
        let runtime = Runtime::new()
            .map_err(|err| Error::new(format!("local ABCI runtime did not start: {err}")))?;
        let connections = runtime
            .block_on(build_abci_connections(ctx))
            .map_err(fail)?;
        Ok(Self::from_connections(connections, runtime))
    }

    pub(crate) fn from_connections(connections: AbciConnections<S, C>, runtime: Runtime) -> Self {
        Self::from_parts(
            connections.consensus,
            connections.mempool,
            connections.info,
            connections.snapshot,
            connections.content,
            Some(connections.ready_rx),
            runtime,
        )
    }

    /// Connections whose first-commit receiver was given to `after_first_commit`.
    pub(crate) fn from_started(
        consensus: ConsensusConnection<S>,
        mempool: MempoolConnection<S>,
        info: InfoConnection<S>,
        snapshot: SnapshotConnection<S>,
        content: ContentConnection<C>,
        runtime: Runtime,
    ) -> Self {
        Self::from_parts(consensus, mempool, info, snapshot, content, None, runtime)
    }

    fn from_parts(
        consensus: ConsensusConnection<S>,
        mempool: MempoolConnection<S>,
        info: InfoConnection<S>,
        snapshot: SnapshotConnection<S>,
        content: ContentConnection<C>,
        ready: Option<oneshot::Receiver<()>>,
        runtime: Runtime,
    ) -> Self {
        Self {
            consensus: Arc::new(consensus),
            mempool: Arc::new(mempool),
            info: Arc::new(info),
            snapshot: Arc::new(snapshot),
            content: Arc::new(content),
            ready: Mutex::new(ready),
            runtime,
        }
    }

    /// Take the first-commit signal. A second call returns `None`.
    ///
    /// Step 5 starts the worker that waits on this. The one-block test reads it until then.
    #[allow(dead_code)]
    pub(crate) fn take_ready(&self) -> Option<oneshot::Receiver<()>> {
        self.ready
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
    }

    /// `InitChain`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn init_chain(&self, request: RequestInitChain) -> Result<ResponseInitChain, Error> {
        let request = to_app(&request)?;
        let response = self
            .runtime
            .block_on(Consensus::init_chain(&*self.consensus, request));
        to_node(&response)
    }

    /// `BeginBlock`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn begin_block(
        &self,
        request: RequestBeginBlock,
    ) -> Result<ResponseBeginBlock, Error> {
        let request = to_app(&request)?;
        let response = self
            .runtime
            .block_on(Consensus::begin_block(&*self.consensus, request));
        to_node(&response)
    }

    /// `DeliverTx`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn deliver_tx(&self, request: RequestDeliverTx) -> Result<ResponseDeliverTx, Error> {
        let request = to_app(&request)?;
        let response = self
            .runtime
            .block_on(Consensus::deliver_tx(&*self.consensus, request));
        to_node(&response)
    }

    /// `EndBlock`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn end_block(&self, request: RequestEndBlock) -> Result<ResponseEndBlock, Error> {
        let request = to_app(&request)?;
        let response = self
            .runtime
            .block_on(Consensus::end_block(&*self.consensus, request));
        to_node(&response)
    }

    /// `Commit`. Sends an empty `RequestCommit`, the same bytes the socket client sends.
    ///
    /// # Errors
    ///
    /// Returns an error when the app response does not decode as the node message.
    pub(crate) fn commit(&self) -> Result<ResponseCommit, Error> {
        let response = self.runtime.block_on(Consensus::commit(
            &*self.consensus,
            abci::types::RequestCommit {},
        ));
        to_node(&response)
    }

    /// `CheckTx`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn check_tx(&self, request: RequestCheckTx) -> Result<ResponseCheckTx, Error> {
        let request = to_app(&request)?;
        let response = self
            .runtime
            .block_on(Mempool::check_tx(&*self.mempool, request));
        to_node(&response)
    }

    /// `Info`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn info(&self, request: RequestInfo) -> Result<ResponseInfo, Error> {
        let request = to_app(&request)?;
        let response = self.runtime.block_on(Info::info(&*self.info, request));
        to_node(&response)
    }

    /// `Query`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn query(&self, request: RequestQuery) -> Result<ResponseQuery, Error> {
        let request = to_app(&request)?;
        let response = self.runtime.block_on(Info::query(&*self.info, request));
        to_node(&response)
    }

    /// `RestoreAppState`.
    ///
    /// # Errors
    ///
    /// Returns an error when the node message and the app message do not decode as each other.
    pub(crate) fn restore_app_state(
        &self,
        request: RequestRestoreAppState,
    ) -> Result<ResponseRestoreAppState, Error> {
        let request = to_app(&request)?;
        let response = self
            .runtime
            .block_on(Snapshot::restore_app_state(&*self.snapshot, request));
        to_node(&response)
    }

    /// One content-channel message. The reply is the content `sum`, or `None` when
    /// the app sends no bytes. Same shape as the socket forward in [`crate::app`].
    ///
    /// # Errors
    ///
    /// Returns an error when the app's reply bytes are not a content message.
    pub(crate) fn content(
        &self,
        peer_id: &str,
        message: ContentMessage,
    ) -> Result<Option<ContentSum>, Error> {
        let response = self.runtime.block_on(Content::content(
            &*self.content,
            abci::types::RequestContent {
                peer_id: peer_id.to_owned(),
                message: NodeMessage::encode_to_vec(&message),
            },
        ));
        if response.message.is_empty() {
            return Ok(None);
        }
        let decoded = ContentMessage::decode(response.message.as_slice())
            .map_err(|err| Error::new(format!("content reply did not decode: {err}")))?;
        Ok(decoded.sum)
    }
}

fn to_app<NodeMsg, AppMsg>(msg: &NodeMsg) -> Result<AppMsg, Error>
where
    NodeMsg: NodeMessage,
    AppMsg: AppMessage + Default,
{
    let bytes = NodeMessage::encode_to_vec(msg);
    AppMessage::decode(bytes.as_slice())
        .map_err(|err| Error::new(format!("ABCI message did not decode for the app: {err}")))
}

fn to_node<AppMsg, NodeMsg>(msg: &AppMsg) -> Result<NodeMsg, Error>
where
    AppMsg: AppMessage,
    NodeMsg: NodeMessage + Default,
{
    let mut bytes = Vec::new();
    AppMessage::encode(msg, &mut bytes)
        .map_err(|err| Error::new(format!("ABCI message did not encode from the app: {err}")))?;
    NodeMessage::decode(bytes.as_slice())
        .map_err(|err| Error::new(format!("ABCI message did not decode for the node: {err}")))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, RwLock};

    use eld_abci_app::abci_interface::AbciConnectionsContext;
    use eld_abci_app::abci_interface::snapshot::SnapshotManager;
    use eld_abci_app::app_state::AppState;
    use eld_abci_app::capacity::capacity_manager::CapacityManager;
    use eld_abci_app::config::{ConsensusConfig, StorageLimits};
    use eld_abci_app::node_identity::LocalNodeIdentity;
    use eld_abci_app::storage::hybrid_storage::HybridStorage;
    use eld_abci_app::storage::rocksdb::RocksDBStorage;
    use eld_app_client::config::ClientConfig;
    use eld_app_common::address::Address;
    use eld_app_common::capacity::CapacityConfig;
    use eld_app_common::protocol_constants::ProtocolHandle;
    use eld_tendermint_proto::abci::{
        RequestBeginBlock, RequestCheckTx, RequestEndBlock, RequestInfo, RequestInitChain,
        RequestQuery, RequestRestoreAppState, ValidatorUpdate,
    };
    use eld_tendermint_proto::content::Message as ContentMessage;
    use eld_tendermint_proto::crypto::{PublicKey, public_key};
    use eld_tendermint_proto::types::Header;
    use tempfile::TempDir;

    use super::LocalAbciApp;

    #[test]
    fn commits_one_block_without_a_socket() {
        let (_dir, app) = test_app();
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        app.init_chain(RequestInitChain {
            chain_id: "test-chain".into(),
            validators: vec![ValidatorUpdate {
                pub_key: Some(PublicKey {
                    sum: Some(public_key::Sum::Ed25519(
                        signing_key.verifying_key().to_bytes().to_vec(),
                    )),
                }),
                power: 100,
            }],
            ..Default::default()
        })
        .expect("init_chain");

        app.begin_block(RequestBeginBlock {
            header: Some(Header {
                height: 1,
                chain_id: "test-chain".into(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("begin_block");
        app.end_block(RequestEndBlock { height: 1 })
            .expect("end_block");
        let commit = app.commit().expect("commit");
        assert_eq!(commit.data.len(), 32, "commit data is the app hash");

        let info = app.info(RequestInfo::default()).expect("info");
        assert_eq!(info.last_block_height, 1);
        assert_eq!(info.last_block_app_hash.as_ref(), commit.data.as_ref());

        let mut ready = app.take_ready().expect("ready receiver");
        ready.try_recv().expect("first commit signals ready");

        let checked = app
            .check_tx(RequestCheckTx {
                tx: vec![0xff, 0xff].into(),
                ..Default::default()
            })
            .expect("check_tx");
        assert_ne!(checked.code, 0);

        let queried = app
            .query(RequestQuery {
                path: "app".into(),
                ..Default::default()
            })
            .expect("query");
        assert_ne!(queried.code, 0);

        let reply = app
            .content("peer", ContentMessage { sum: None })
            .expect("content");
        assert!(reply.is_none());

        let restored = app
            .restore_app_state(RequestRestoreAppState::default())
            .expect("restore");
        assert_ne!(restored.code, 0);
    }

    fn test_app() -> (TempDir, LocalAbciApp<HybridStorage, HybridStorage>) {
        let temp_dir = TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("rocksdb");
        let rocks = Arc::new(RocksDBStorage::new(&db_path).expect("rocksdb"));
        let storage = Arc::new(HybridStorage::new(rocks));
        let cap_dir = temp_dir.path().join("capacity");
        std::fs::create_dir_all(&cap_dir).expect("capacity dir");

        let consensus_config = Arc::new(Mutex::new(ConsensusConfig {
            chain_id: "test-chain".to_string(),
            app_host: "127.0.0.1".to_string(),
            app_port: "8080".to_string(),
            accounts: HashMap::new(),
            storage_limits: StorageLimits::default(),
        }));
        let cli = Arc::new(eld_app_client::facade::ChainClient::new(
            ClientConfig {
                node_host: "127.0.0.1".to_string(),
                node_port: "26657".to_string(),
                chain_id: "test-chain".to_string(),
                faucet_host: "127.0.0.1".to_string(),
                faucet_port: "8080".to_string(),
                faucet_end_point: "/faucet/request".to_string(),
                faucet_url: None,
                app_port: "9001".to_string(),
                node_url: None,
                app_url: None,
            },
            eld_app_common::fee::FeeConfig::default(),
        ));
        let provider =
            Address::parse_hex_str("0xcccccccccccccccccccccccccccccccccccccccc").expect("provider");
        let capacity_manager = Arc::new(CapacityManager::new(
            CapacityConfig {
                capacity_dir: cap_dir,
                max_capacity_gb: 10,
                provider_id: provider,
                auto_register: true,
                registration_retry_interval_secs: 60,
                tendermint_rpc_url: "http://127.0.0.1:26657".to_string(),
            },
            "wallet1".to_string(),
            Arc::clone(&cli),
            Arc::clone(&consensus_config),
            ProtocolHandle::installed_local_dev(),
        ));
        let local_identity = Arc::new(RwLock::new(LocalNodeIdentity {
            consensus_validator_address: Some(
                Address::parse_hex_str("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                    .expect("identity"),
            ),
            capacity_validator_address: None,
            node_id: None,
        }));

        let app = LocalAbciApp::start(AbciConnectionsContext {
            consensus_config,
            protocol: ProtocolHandle::installed_local_dev(),
            storage: Arc::clone(&storage),
            content_temp_storage: storage.clone(),
            snapshot_manager: Arc::new(SnapshotManager::new(storage)),
            init_data: false,
            capacity_manager,
            cli,
            local_identity,
            committed_state: Arc::new(Mutex::new(AppState::default())),
            current_state: Arc::new(Mutex::new(None)),
            pinboard_prune_tx: tokio::sync::mpsc::unbounded_channel().0,
        })
        .expect("local app");
        (temp_dir, app)
    }
}
