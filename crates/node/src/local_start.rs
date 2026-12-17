//! In-process app startup when `ELD_ABCI_APP=local`.
//!
//! Tendermint flags stay `--home` and `--proxy-app`. This module reads the same
//! app paths `eld-node` already reads. The app database is not placed under the
//! Tendermint home. The Axum server listens on `config.json` `app_port`.

use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use eld_abci_app::abci_interface::consensus::ConsensusConnection;
use eld_abci_app::abci_interface::content::ContentConnection;
use eld_abci_app::abci_interface::info::InfoConnection;
use eld_abci_app::abci_interface::mempool::MempoolConnection;
use eld_abci_app::abci_interface::snapshot::SnapshotConnection;
use eld_abci_app::abci_interface::snapshot::SnapshotManager;
use eld_abci_app::abci_interface::{AbciConnectionsContext, build_abci_connections};
use eld_abci_app::app_state::AppState;
use eld_abci_app::capacity::capacity_manager::CapacityManager;
use eld_abci_app::capacity::on_ready::after_first_commit;
use eld_abci_app::config::{AppConfig, ConsensusConfig, HttpCorsConfig, resolve_db_path};
use eld_abci_app::http_server::{ContentServerBindContext, bind_content_server};
use eld_abci_app::indexer::TransactionIndexer;
use eld_abci_app::node_identity::{
    LocalNodeIdentity, capacity_validator_address_from_wallet,
    resolve_capacity_validator_wallet_name_from_env,
};
use eld_abci_app::storage::hybrid_storage::HybridStorage;
use eld_abci_app::storage::pinboard_blob_gc::start_pinboard_blob_gc_worker;
use eld_abci_app::storage::pinboard_prune::start_pinboard_prune_worker;
use eld_abci_app::storage::rocksdb::RocksDBStorage;
use eld_abci_app::storage::traits::ProtocolConstantsStorage;
use eld_app_client::ChainClient;
use eld_app_common::capacity::CapacityConfig;
use eld_app_common::protocol_constants::{ProtocolConstants, ProtocolHandle};
use eld_tendermint_types::{Level, log_line};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::app::AbciApp;
use crate::error::{Error, fail};
use crate::local_app::LocalAbciApp;
use crate::log::log_abci_handshake;

/// `local` runs the app in this process. `proxy` or unset dials `proxy_app`.
pub(crate) const ELD_ABCI_APP_ENV: &str = "ELD_ABCI_APP";

/// Where this process gets its ABCI app. Chosen once at startup.
pub(crate) enum AppSource {
    /// Dial `proxy_app`.
    Proxy(String),
    /// In-process connections. Paths are the ones `eld-node` already opens.
    Local(LocalAppPaths),
}

impl AppSource {
    /// `ELD_ABCI_APP=local` is the in-process app. Unset or `proxy` dials `proxy_app`.
    pub(crate) fn from_env(proxy_app: &str) -> Result<Self, Error> {
        match std::env::var(ELD_ABCI_APP_ENV) {
            Err(std::env::VarError::NotPresent) => Ok(Self::Proxy(proxy_app.to_owned())),
            Err(err) => Err(fail(err)),
            Ok(value) => match value.trim() {
                "local" => Ok(Self::Local(LocalAppPaths::from_env()?)),
                "proxy" => Ok(Self::Proxy(proxy_app.to_owned())),
                other => Err(Error::new(format!(
                    "{ELD_ABCI_APP_ENV} must be local or proxy, got {other}"
                ))),
            },
        }
    }
}

/// Files the in-process app opens. Same paths `eld-node` opens.
pub(crate) struct LocalAppPaths {
    pub consensus_config: String,
    pub db_path: String,
    pub app_config: String,
    pub wallets_path: String,
    pub wallet_name: String,
}

impl LocalAppPaths {
    /// Consensus config and db path follow `ELD_CONSENSUS_CONFIG_PATH` and `ELD_DB_PATH`.
    /// `config.json` and `wallets.json` stay at the `eld-node` defaults.
    /// The wallet name is `ELD_CAPACITY_VALIDATOR_WALLET_NAME`.
    pub(crate) fn from_env() -> Result<Self, Error> {
        let wallet_name = resolve_capacity_validator_wallet_name_from_env().map_err(fail)?;
        Ok(Self {
            consensus_config: ConsensusConfig::resolve_path(None),
            db_path: resolve_db_path(None),
            app_config: eld_app_client::config::DEFAULT_CONFIG_PATH.to_owned(),
            wallets_path: eld_app_client::config::WALLETS_PATH.to_owned(),
            wallet_name,
        })
    }
}

/// Build the in-process app and log the same handshake as the socket path.
pub(crate) fn open_local_app(paths: &LocalAppPaths) -> Result<AbciApp, Error> {
    log_line(
        Level::Info,
        "proxy",
        "ABCI app is in-process",
        &[("db", paths.db_path.as_str())],
    );
    let loaded = load_app_files(paths)?;
    let runtime = Runtime::new().map_err(fail)?;
    let connections = runtime.block_on(assemble(loaded, paths))?;
    let local = LocalAbciApp::from_started(
        connections.consensus,
        connections.mempool,
        connections.info,
        connections.snapshot,
        connections.content,
        runtime,
    );
    let app = AbciApp::new_local(Arc::new(local));
    let info = app.info().map_err(fail)?;
    log_abci_handshake(&info);
    Ok(app)
}

struct LoadedApp {
    consensus_config: Arc<Mutex<ConsensusConfig>>,
    protocol: ProtocolHandle,
    storage: Arc<HybridStorage>,
    rocks: Arc<RocksDBStorage>,
    indexer: bool,
    app_port: String,
    http_cors: HttpCorsConfig,
    cli: Arc<ChainClient>,
    capacity_size_mb: u64,
    capacity_storage_path: String,
    tendermint_rpc_url: String,
}

fn load_app_files(paths: &LocalAppPaths) -> Result<LoadedApp, Error> {
    let consensus = ConsensusConfig::load_for_node(&paths.consensus_config, None).map_err(fail)?;
    let chain_id = consensus.chain_id.clone();
    let consensus_config = Arc::new(Mutex::new(consensus));

    let rocks = Arc::new(RocksDBStorage::new(Path::new(&paths.db_path)).map_err(fail)?);
    let storage = Arc::new(HybridStorage::new(Arc::clone(&rocks)));
    let protocol = ProtocolHandle::new();
    if AppState::has_persisted_app_state_tip(storage.as_ref()).map_err(fail)? {
        let constants = storage.get_protocol_constants();
        if protocol.set(constants).is_err() {
            return Err(Error::new("protocol constants were set concurrently"));
        }
        log_line(
            Level::Info,
            "proxy",
            "Loaded protocol constants from RocksDB",
            &[],
        );
    }

    let app_config = AppConfig::from_file(&paths.app_config).map_err(fail)?;
    let app_port = app_config.client.app_port.clone();
    let http_cors = app_config.node.http_cors.clone();
    let mut client_config = app_config.client;
    client_config.chain_id = chain_id;
    let (capacity_size_mb, capacity_storage_path) = match (
        app_config.node.capacity_size_mb,
        app_config.node.capacity_storage_path,
    ) {
        (Some(mb), Some(path)) => (mb, path),
        _ => {
            return Err(Error::new(
                "capacity_size_mb and capacity_storage_path must both be set in the app config",
            ));
        }
    };
    let tendermint_rpc_url = format!(
        "http://{}:{}",
        client_config.node_host, client_config.node_port
    );
    let fee_config = protocol
        .get()
        .map(ProtocolConstants::fee_config)
        .unwrap_or_default();
    let cli = Arc::new(
        ChainClient::with_wallets(client_config, fee_config, &paths.wallets_path).map_err(fail)?,
    );

    Ok(LoadedApp {
        consensus_config,
        protocol,
        storage,
        rocks,
        indexer: app_config.node.indexer,
        app_port,
        http_cors,
        cli,
        capacity_size_mb,
        capacity_storage_path,
        tendermint_rpc_url,
    })
}

async fn assemble(
    loaded: LoadedApp,
    paths: &LocalAppPaths,
) -> Result<StartedConnections<HybridStorage, HybridStorage>, Error> {
    let wallet = match loaded
        .cli
        .get_wallet_by_name(paths.wallet_name.clone())
        .await
        .map_err(fail)?
    {
        Some(wallet) => wallet,
        None => {
            return Err(Error::new(format!(
                "wallet '{}' was not found in {}",
                paths.wallet_name, paths.wallets_path
            )));
        }
    };
    let address = capacity_validator_address_from_wallet(&wallet);
    let address_text = address.hex_with_prefix();
    log_line(
        Level::Info,
        "proxy",
        "capacity validator wallet",
        &[
            ("wallet", paths.wallet_name.as_str()),
            ("address", address_text.as_str()),
        ],
    );

    let manager = CapacityManager::new(
        CapacityConfig {
            capacity_dir: Path::new(&loaded.capacity_storage_path).to_path_buf(),
            max_capacity_gb: loaded.capacity_size_mb / 1024,
            provider_id: address,
            auto_register: true,
            registration_retry_interval_secs: 60,
            tendermint_rpc_url: loaded.tendermint_rpc_url.clone(),
        },
        paths.wallet_name.clone(),
        Arc::clone(&loaded.cli),
        Arc::clone(&loaded.consensus_config),
        loaded.protocol.clone(),
    );
    manager.initialize().await.map_err(fail)?;
    manager
        .allocate_capacity(loaded.capacity_size_mb)
        .await
        .map_err(fail)?;

    let local_identity = Arc::new(RwLock::new(LocalNodeIdentity {
        consensus_validator_address: None,
        capacity_validator_address: Some(address),
        node_id: None,
    }));
    let committed_state = Arc::new(Mutex::new(AppState::default()));
    let current_state = Arc::new(Mutex::new(None));
    let (pinboard_prune_tx, pinboard_prune_rx) = mpsc::unbounded_channel();
    let manager = Arc::new(manager);
    let storage = Arc::clone(&loaded.storage);
    let built = build_abci_connections(AbciConnectionsContext {
        consensus_config: Arc::clone(&loaded.consensus_config),
        protocol: loaded.protocol.clone(),
        storage: Arc::clone(&storage),
        content_temp_storage: storage,
        snapshot_manager: Arc::new(SnapshotManager::new(Arc::clone(&loaded.storage))),
        init_data: false,
        capacity_manager: Arc::clone(&manager),
        cli: Arc::clone(&loaded.cli),
        local_identity: Arc::clone(&local_identity),
        committed_state: Arc::clone(&committed_state),
        current_state: Arc::clone(&current_state),
        pinboard_prune_tx,
    })
    .await
    .map_err(fail)?;

    let rocks = loaded.rocks;
    start_pinboard_blob_gc_worker(
        Arc::clone(&rocks),
        Arc::clone(&built.chain_tip),
        Arc::clone(&manager),
    );
    log_line(
        Level::Info,
        "proxy",
        "Starting pinboard metadata prune worker",
        &[],
    );
    start_pinboard_prune_worker(Arc::clone(&rocks), Arc::clone(&manager), pinboard_prune_rx);
    let indexer = if loaded.indexer {
        let indexer = Arc::new(TransactionIndexer::new(Arc::clone(&rocks)));
        indexer.clone().start(loaded.tendermint_rpc_url);
        Some(indexer)
    } else {
        None
    };
    let app_port = loaded.app_port.clone();
    let serve = bind_content_server(ContentServerBindContext {
        rocks_db_storage: rocks,
        consensus_config: loaded.consensus_config,
        protocol: loaded.protocol,
        transaction_indexer: indexer,
        cli: loaded.cli,
        capacity_manager: Arc::clone(&manager),
        local_identity: Arc::clone(&local_identity),
        committed_state,
        current_state,
        app_port: app_port.clone(),
        http_cors: loaded.http_cors,
    })
    .await
    .map_err(fail)?;
    log_line(
        Level::Info,
        "proxy",
        "Content server listening",
        &[("app_port", app_port.as_str())],
    );
    tokio::spawn(async move {
        if let Err(err) = serve.await {
            let message = err.to_string();
            log_line(
                Level::Error,
                "proxy",
                "Content server stopped",
                &[("error", message.as_str())],
            );
        }
    });
    tokio::spawn(after_first_commit(built.ready_rx, manager, local_identity));

    Ok(StartedConnections {
        consensus: built.consensus,
        mempool: built.mempool,
        info: built.info,
        snapshot: built.snapshot,
        content: built.content,
    })
}

struct StartedConnections<S, C>
where
    S: eld_abci_app::storage::traits::ConsensusConnectionStorage,
    C: eld_abci_app::abci_interface::content::ContentTempStorage + 'static,
{
    consensus: ConsensusConnection<S>,
    mempool: MempoolConnection<S>,
    info: InfoConnection<S>,
    snapshot: SnapshotConnection<S>,
    content: ContentConnection<C>,
}

#[cfg(test)]
mod tests {
    use std::fs;

    use ed25519_dalek::SigningKey;
    use eld_app_common::protocol_constants::{GenesisAppState, ProtocolConstants};
    use eld_app_common::wallet::Wallet;
    use eld_tendermint_crypto::{PrivKey, PubKey};
    use eld_tendermint_state::{StateStore, apply_block, load_or_init_chain};
    use eld_tendermint_store::RocksDb;
    use eld_tendermint_types::{
        Block, BlockId, ChainId, EvidenceList, GenesisDoc, GenesisValidator, Time, Txs,
        hash_consensus_params, median_time,
    };
    use tempfile::TempDir;

    use super::LocalAppPaths;
    use super::open_local_app;

    #[test]
    fn local_init_chain_then_apply_block_without_a_socket() {
        let home = TempDir::new().expect("tendermint home");
        let app_dir = TempDir::new().expect("app dir");
        let db_path = app_dir.path().join("rocksdb");
        let capacity_path = app_dir.path().join("capacity");
        fs::create_dir_all(&capacity_path).expect("capacity dir");
        let app_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("free app port");
        let app_port = app_listener
            .local_addr()
            .expect("app port")
            .port()
            .to_string();
        drop(app_listener);

        let consensus_path = app_dir.path().join("consensus_config.json");
        fs::write(
            &consensus_path,
            r#"{
                "chain_id": "test-chain",
                "app_host": "127.0.0.1",
                "app_port": "26658",
                "accounts": {}
            }"#,
        )
        .expect("consensus config");

        let app_config_path = app_dir.path().join("config.json");
        let app_config = serde_json::json!({
            "node_host": "127.0.0.1",
            "node_port": "1",
            "faucet_host": "127.0.0.1",
            "faucet_port": "8080",
            "faucet_end_point": "/faucet/request",
            "app_port": app_port,
            "chain_id": "test-chain",
            "capacity_size_mb": 1,
            "capacity_storage_path": capacity_path,
        });
        fs::write(
            &app_config_path,
            serde_json::to_string(&app_config).expect("app config json"),
        )
        .expect("app config");

        let wallet = Wallet::from_signing_key("cap".to_owned(), SigningKey::from_bytes(&[7u8; 32]));
        let wallets_path = app_dir.path().join("wallets.json");
        fs::write(
            &wallets_path,
            serde_json::to_string(&[wallet.to_json()]).expect("wallets json"),
        )
        .expect("wallets");

        let mut app = open_local_app(&LocalAppPaths {
            consensus_config: consensus_path.display().to_string(),
            db_path: db_path.display().to_string(),
            app_config: app_config_path.display().to_string(),
            wallets_path: wallets_path.display().to_string(),
            wallet_name: "cap".to_owned(),
        })
        .expect("local app");

        let state_dir = home.path().join("data/state");
        fs::create_dir_all(&state_dir).expect("state dir");
        let state_db = RocksDb::open(state_dir).expect("tendermint state db");
        let state_store = StateStore::new(state_db);
        let app_state = serde_json::to_value(GenesisAppState {
            protocol_constants: ProtocolConstants::local_dev(),
        })
        .expect("genesis app_state");
        let mut genesis = GenesisDoc {
            genesis_time: Time::from_unix_parts(1_600_000_000, 0),
            chain_id: ChainId::new("test-chain"),
            initial_height: 0,
            consensus_params: None,
            validators: vec![GenesisValidator {
                address: Vec::new(),
                pub_key: signing_key(),
                power: 10,
                name: String::new(),
            }],
            app_hash: vec![0x11; 32],
            app_state: Some(app_state),
        };
        let state = load_or_init_chain(&state_store, &mut genesis, |request| {
            app.init_chain(request)
        })
        .expect("init_chain");
        let (block, block_id) = height_one(&state);
        let applied = apply_block(&state, &block_id, &block, &mut app).expect("apply_block");

        assert_eq!(applied.state.last_block_height, 1);
        assert_eq!(applied.state.app_hash.len(), 32);
        let info = app.info().expect("info");
        assert_eq!(info.last_block_height, 1);
        assert_eq!(
            info.last_block_app_hash.as_ref(),
            applied.state.app_hash.as_slice()
        );
    }

    fn signing_key() -> PubKey {
        PrivKey::generate()
            .public_key()
            .expect("ed25519 public key")
    }

    fn height_one(state: &eld_tendermint_state::State) -> (Block, BlockId) {
        let mut block = Block::make_block(
            state.initial_height,
            Txs::new(Vec::new()),
            None,
            EvidenceList::new(Vec::new()),
        );
        fill_header(&mut block, state);
        let id = BlockId {
            hash: block
                .header
                .hash()
                .expect("header hash")
                .as_bytes()
                .to_vec(),
            part_set_header: eld_tendermint_types::PartSetHeader::default(),
        };
        (block, id)
    }

    fn fill_header(block: &mut Block, state: &eld_tendermint_state::State) {
        block.header.chain_id = state.chain_id.clone();
        block.header.time = if block.header.height == state.initial_height {
            state.last_block_time
        } else if let Some(commit) = &block.last_commit {
            median_time(commit, &state.last_validators)
        } else {
            state.last_block_time
        };
        block.header.last_block_id = state.last_block_id.clone();
        block.header.validators_hash = state
            .validators
            .hash()
            .expect("validators hash")
            .as_bytes()
            .to_vec();
        block.header.next_validators_hash = state
            .next_validators
            .hash()
            .expect("next validators hash")
            .as_bytes()
            .to_vec();
        block.header.consensus_hash = hash_consensus_params(&state.consensus_params)
            .as_bytes()
            .to_vec();
        block.header.app_hash = state.app_hash.clone();
        block.header.last_results_hash = state.last_results_hash.clone();
        block.header.proposer_address = state
            .validators
            .proposer()
            .expect("proposer")
            .address
            .clone();
    }
}
