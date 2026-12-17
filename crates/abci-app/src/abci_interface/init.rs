//! Build the five ABCI connections without listening.
//!
//! `eld-node` wraps the result in `abci::async_api::Server` and binds the port.
//! A later in-process node can call the same connections directly.

use std::sync::{Arc, Mutex, RwLock};

use eld_app_common::cado::{CADOMetadata, CadoBody, CadoPath, CadoPathKey, CadoType};
use eld_app_common::error::{EldError, ErrorBuilder};
use eld_app_common::protocol_constants::ProtocolHandle;
use tokio::sync::{mpsc, oneshot};
use tracing::{error, info};

use crate::abci_interface::chain_tip::ChainTip;
use crate::abci_interface::consensus::{ConsensusConnection, ConsensusConnectionNewContext};
use crate::abci_interface::content::{ContentConnection, ContentContext, ContentTempStorage};
use crate::abci_interface::info::InfoConnection;
use crate::abci_interface::mempool::MempoolConnection;
use crate::abci_interface::snapshot::{
    SnapshotConnection, SnapshotConnectionNewContext, SnapshotManager,
};
use crate::app_state::{AppState, FrontierSnapshotStore, LivePin, LivePinSet};
use crate::capacity::capacity_manager::CapacityManager;
use crate::config::ConsensusConfig;
use crate::errors::handle_fatal_eld_error;
use crate::node_identity::LocalNodeIdentity;
use crate::storage::traits::ConsensusConnectionStorage;

/// Inputs for [`build_abci_connections`].
pub struct AbciConnectionsContext<S, C>
where
    S: ConsensusConnectionStorage,
    C: ContentTempStorage + 'static,
{
    pub consensus_config: Arc<Mutex<ConsensusConfig>>,
    pub protocol: ProtocolHandle,
    pub storage: Arc<S>,
    pub content_temp_storage: Arc<C>,
    pub snapshot_manager: Arc<SnapshotManager<S>>,
    pub init_data: bool,
    pub capacity_manager: Arc<CapacityManager>,
    pub cli: Arc<eld_app_client::facade::ChainClient>,
    pub local_identity: Arc<RwLock<LocalNodeIdentity>>,
    pub committed_state: Arc<Mutex<AppState>>,
    pub current_state: Arc<Mutex<Option<AppState>>>,
    pub pinboard_prune_tx: mpsc::UnboundedSender<Vec<LivePin>>,
}

/// The five ABCI connections, the chain tip, and the first-commit signal.
///
/// `ready_rx` completes after the first consensus commit whose block height is
/// greater than zero. The sender lives on the consensus connection.
pub struct AbciConnections<S, C>
where
    S: ConsensusConnectionStorage,
    C: ContentTempStorage + 'static,
{
    pub consensus: ConsensusConnection<S>,
    pub mempool: MempoolConnection<S>,
    pub info: InfoConnection<S>,
    pub snapshot: SnapshotConnection<S>,
    pub content: ContentConnection<C>,
    pub chain_tip: Arc<ChainTip>,
    pub ready_rx: oneshot::Receiver<()>,
}

/// Restore persisted state, or stage genesis accounts in the cache on a fresh start.
///
/// Does not bind a port and does not start the ABCI listener.
pub async fn build_abci_connections<S, C>(
    ctx: AbciConnectionsContext<S, C>,
) -> Result<AbciConnections<S, C>, EldError>
where
    S: ConsensusConnectionStorage,
    C: ContentTempStorage + 'static,
{
    let AbciConnectionsContext {
        consensus_config,
        protocol,
        storage,
        content_temp_storage,
        snapshot_manager,
        init_data,
        capacity_manager,
        cli,
        local_identity,
        committed_state: committed_state_mutex,
        current_state,
        pinboard_prune_tx,
    } = ctx;

    let has_persisted_state = match AppState::has_persisted_app_state_tip(storage.as_ref()) {
        Ok(value) => value,
        Err(e) => handle_fatal_eld_error(e),
    };
    let fresh_start = !init_data && !has_persisted_state;

    if has_persisted_state && !init_data {
        info!("Persisted AppStateTip found in RocksDB; restoring committed state on startup");
    }

    let mut committed_state = match committed_state_mutex.lock() {
        Ok(state) => state,
        Err(e) => handle_fatal_eld_error(e.into()),
    };
    committed_state.envelope.init_empty_trie();

    if fresh_start {
        let chain_id = match consensus_config.lock() {
            Ok(config) => config.chain_id.clone(),
            Err(e) => handle_fatal_eld_error(e.into()),
        };

        committed_state.chain_id = chain_id;

        let accounts = match consensus_config.lock() {
            Ok(state) => state.accounts.clone(),
            Err(e) => handle_fatal_eld_error(e.into()),
        };

        let mut ordered_accounts: Vec<(&String, &eld_app_common::account::Account)> =
            accounts.iter().collect();
        ordered_accounts.sort_by(|(left_name, left_account), (right_name, right_account)| {
            left_account
                .address()
                .hex_with_prefix()
                .cmp(&right_account.address().hex_with_prefix())
                .then_with(|| left_name.cmp(right_name))
        });

        for (_name, account) in ordered_accounts {
            let serialized = bincode::serialize(&account)
                .map_err(|e| ErrorBuilder::storage_error("serialize account", &e.to_string()))?;

            let address_str = account.address().hex_with_prefix();

            let metadata = CADOMetadata::new(CadoType::Account, address_str.clone());

            let path_name =
                match CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address())) {
                    Ok(cado) => cado,
                    Err(e) => handle_fatal_eld_error(e),
                };
            let account_cado = CadoBody::mutable_new(serialized, metadata);
            committed_state
                .envelope
                .update_cado_cache(path_name, account_cado);
        }

        // Validators list and validator accounts are now set in init_chain
        // which is called by Tendermint with validators from the genesis file.
        // Genesis CADOs stay in cado_cache until the first commit(); app_hash is set in end_block.
    } else {
        match committed_state.initialize_with_data(storage.as_ref()) {
            Ok(_) => info!("Initialized consensus state from db"),
            Err(e) => {
                error!("Error initializing consensus from db: {}", e);
                handle_fatal_eld_error(e);
            }
        }
    }

    let stored_pins = match storage.list_pinboard_pins() {
        Ok(pins) => pins,
        Err(e) => handle_fatal_eld_error(e),
    };
    info!(
        pins = stored_pins.len(),
        "Restored pinboard pins into LivePinSet"
    );
    let live_pins = Arc::new(Mutex::new(LivePinSet::from(stored_pins)));

    let chain_id = {
        let config = match consensus_config.lock() {
            Ok(config) => config,
            Err(e) => handle_fatal_eld_error(e.into()),
        };
        config.chain_id.clone()
    };

    let chain_tip = Arc::new(ChainTip::from_app_state(&committed_state));
    drop(committed_state);

    let (ready_tx, ready_rx) = oneshot::channel();
    let frontier_snapshot_store = FrontierSnapshotStore::new();
    let content = ContentConnection::new(ContentContext {
        capacity: Arc::clone(&capacity_manager),
        blobs: content_temp_storage,
        committed_state: Arc::clone(&committed_state_mutex),
        local_identity: Arc::clone(&local_identity),
        cli,
    });
    let consensus = ConsensusConnection::new(ConsensusConnectionNewContext {
        consensus_config: consensus_config.clone(),
        protocol: protocol.clone(),
        committed_state: committed_state_mutex.clone(),
        chain_tip: chain_tip.clone(),
        current_state,
        storage: storage.clone(),
        snapshot_manager: snapshot_manager.clone(),
        ready_tx: Some(ready_tx),
        capacity_manager,
        local_identity,
        live_pins,
        pinboard_prune_tx,
        frontier_snapshot_store: frontier_snapshot_store.clone(),
    });

    let mempool = MempoolConnection::new(
        chain_id,
        protocol.clone(),
        committed_state_mutex.clone(),
        storage.clone(),
    );
    let info = InfoConnection::new(
        committed_state_mutex.clone(),
        chain_tip.clone(),
        storage.clone(),
        protocol,
        frontier_snapshot_store.clone(),
    );
    let snapshot = SnapshotConnection::new(SnapshotConnectionNewContext {
        manager: snapshot_manager,
        committed_state: committed_state_mutex,
        current_state: consensus.current_state.clone(),
        chain_tip: chain_tip.clone(),
        storage,
        frontier_snapshot_store,
    });

    Ok(AbciConnections {
        consensus,
        mempool,
        info,
        snapshot,
        content,
        chain_tip,
        ready_rx,
    })
}
