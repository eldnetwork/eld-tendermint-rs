//! Load one home, start the reactors, then serve REST and JSON-RPC.

use std::env;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use eld_tendermint_abci::SocketClient;
use eld_tendermint_blockchain::{
    Reactor as BlockchainReactor, channel_descriptors as blockchain_channels,
};
use eld_tendermint_config::{Config, StorageConfig, load_home, resolve_home};
use eld_tendermint_consensus::{
    Node, NodeExtras, Reactor as ConsensusReactor, catch_up_prune,
    channel_descriptors as consensus_channels, remove_wal_segments_before, spawn_prune,
};
use eld_tendermint_content::{
    ContentSendQueue, Reactor as ContentReactor, channel_descriptors as content_channels,
};
use eld_tendermint_crypto::marshal_pub_key;
use eld_tendermint_evidence::{
    Pool as EvidencePool, Reactor as EvidenceReactor, channel_descriptors as evidence_channels,
};
use eld_tendermint_mempool::{
    Mempool, Reactor as MempoolReactor, channel_descriptors as mempool_channels,
};
use eld_tendermint_p2p::{AddrBook, NodeKey, PexReactor, Switch, pex_channel_descriptors};
use eld_tendermint_privval::{FilePV, PrivValidator, RemoteSigner};
use eld_tendermint_state::{
    CommitEvents, IndexTxs, StateStore, TM_CORE_SEMVER, TxIndex, load_or_init_chain,
};
use eld_tendermint_store::{BlockStore, RocksDb};
use eld_tendermint_types::{BLOCK_PROTOCOL, Level, log_line, upper_hex};

use crate::app::{AbciApp, info_request};
use crate::boot_mode::{BootMode, PreparedNode, detect_boot_mode};
use crate::error::{Error, fail};
use crate::restore::prepare_restore;
use crate::rpc::NodeStatus;
use crate::ws::{CommitPublisher, SubscriptionHub};

/// `eld-tendermint start [--home <dir>] [--proxy-app <addr>]` blocks on the connection accept loop. That loop serves REST and JSON-RPC.
/// `eld-tendermint unsafe-reset-all` returns after wiping chain data.
///
/// # Errors
///
/// Returns the first startup or reset failure. The caller prints it and exits 1.
pub fn run() -> Result<(), Error> {
    match command_from_args()? {
        Command::Start { home, proxy_app } => {
            let process = boot(&home, proxy_app.as_deref())?;
            let listener = TcpListener::bind(process.rpc_addr).map_err(fail)?;
            let bound = listener.local_addr().map_err(fail)?;
            println!("rpc: {bound}");
            let _ = io::stdout().flush();
            let rpc_addr = bound.to_string();
            log_line(
                Level::Info,
                "rpc",
                "RPC listener",
                &[("addr", rpc_addr.as_str())],
            );
            crate::connection::serve(listener, Arc::clone(&process.status))
        }
        Command::UnsafeResetAll {
            home,
            keep_addr_book,
        } => crate::reset::unsafe_reset_all(&home, keep_addr_book),
    }
}

enum Command {
    Start {
        home: PathBuf,
        proxy_app: Option<String>,
    },
    UnsafeResetAll {
        home: PathBuf,
        keep_addr_book: bool,
    },
}

struct NodeProcess {
    switch: Arc<Switch>,
    running: Arc<AtomicBool>,
    poll: Option<JoinHandle<()>>,
    prune: Option<JoinHandle<()>>,
    status: Arc<NodeStatus>,
    rpc_addr: SocketAddr,
}

impl Drop for NodeProcess {
    fn drop(&mut self) {
        log_line(Level::Info, "main", "Stopping Node", &[]);
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.prune.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.poll.take() {
            let _ = handle.join();
        }
    }
}

fn boot(home: &Path, proxy_app: Option<&str>) -> Result<NodeProcess, Error> {
    let mut mode = detect_boot_mode(home)?;
    loop {
        mode = match mode {
            BootMode::Fresh => BootMode::Running(prepare_fresh(home, proxy_app)?),
            BootMode::Restore => BootMode::Running(prepare_restore(home, proxy_app)?),
            BootMode::Running(prepared) => return start_from_existing_state(prepared),
        };
    }
}

fn prepare_fresh(home: &Path, proxy_app: Option<&str>) -> Result<PreparedNode, Error> {
    let mut config = load_home(home).map_err(fail)?;
    if let Some(proxy_app) = proxy_app {
        config.base.proxy_app = proxy_app.to_owned();
    }
    let block = BLOCK_PROTOCOL.to_string();
    log_line(
        Level::Info,
        "main",
        "Version info",
        &[
            ("tendermint_version", TM_CORE_SEMVER),
            ("block", block.as_str()),
            ("p2p", "8"),
        ],
    );
    let mut genesis = config.load_genesis().map_err(fail)?;
    let node_key = NodeKey::load(config.node_key_file()).map_err(fail)?;
    let node_id = node_key.id().map_err(fail)?;
    let key_file = config.node_key_file().display().to_string();
    log_line(
        Level::Info,
        "p2p",
        "P2P Node ID",
        &[("ID", node_id.as_str()), ("file", key_file.as_str())],
    );
    let pv: Box<dyn PrivValidator> = if config.base.priv_validator_laddr.is_empty() {
        Box::new(
            FilePV::load(
                config.priv_validator_key_file(),
                config.priv_validator_state_file(),
            )
            .map_err(fail)?,
        )
    } else {
        Box::new(
            RemoteSigner::dial(&config.base.priv_validator_laddr, genesis.chain_id.as_str())
                .map_err(fail)?,
        )
    };
    let block_store = open_block_store(&config)?;
    let state_store = Arc::new(open_state_store(&config)?);
    let app = connect_app(&config.base.proxy_app)?;
    let state = load_or_init_chain(&state_store, &mut genesis, |request| {
        app.init_chain(request)
    })
    .map_err(fail)?;
    if state.version.consensus.block != BLOCK_PROTOCOL {
        let software = BLOCK_PROTOCOL.to_string();
        let state_block = state.version.consensus.block.to_string();
        log_line(
            Level::Info,
            "main",
            "Software and state have different block protocols",
            &[
                ("software", software.as_str()),
                ("state", state_block.as_str()),
            ],
        );
    }
    Ok(PreparedNode {
        config,
        genesis,
        node_key,
        node_id,
        pv,
        block_store,
        state_store,
        app,
        state,
        restore_home: None,
    })
}

fn start_from_existing_state(prepared: PreparedNode) -> Result<NodeProcess, Error> {
    let PreparedNode {
        config,
        genesis,
        node_key,
        node_id,
        pv,
        block_store,
        state_store,
        app,
        state,
        restore_home,
    } = prepared;
    let fast_sync = config.base.fast_sync && config.fastsync.version == "v0";
    // Fresh keeps today's path (consensus starts immediately). Restore waits for
    // blockchain fast sync before SwitchToConsensus (Go waitSync).
    let wait_sync = restore_home.is_some() && fast_sync;
    let tx_index = open_tx_index(&config)?;
    let tx_for_reactors = tx_index
        .as_ref()
        .map(|index| Arc::clone(index) as Arc<dyn IndexTxs>);
    let tx_for_prune = tx_for_reactors.clone();
    if let Some(header) = block_store.load_summary_header() {
        spawn_prune(
            Arc::clone(&block_store),
            tx_for_reactors.clone(),
            header.end_height,
        );
    }
    let subscriptions = Arc::new(SubscriptionHub::new());
    let events: Option<Arc<dyn CommitEvents>> =
        Some(Arc::new(CommitPublisher::new(Arc::clone(&subscriptions))));
    let blockchain = if fast_sync {
        Some(BlockchainReactor::new(
            Arc::clone(&block_store),
            Arc::clone(&state_store),
            state.clone(),
            app.clone(),
            tx_for_reactors.clone(),
            events.clone(),
        ))
    } else {
        None
    };
    let pub_key = pv.get_pub_key();
    let address_bytes = pub_key.address();
    let voting_power = genesis
        .validators
        .iter()
        .find(|validator| validator.address.as_slice() == address_bytes.as_slice())
        .map(|validator| validator.power)
        .unwrap_or(0);
    let validator_address = hex::encode(address_bytes).to_ascii_uppercase();
    let validator_message = if genesis
        .validators
        .iter()
        .any(|validator| validator.address.as_slice() == address_bytes.as_slice())
    {
        "This node is a validator"
    } else {
        "This node is not a validator"
    };
    log_line(
        Level::Info,
        "consensus",
        validator_message,
        &[("addr", validator_address.as_str())],
    );
    let pub_key_json = serde_json::from_str(&marshal_pub_key(&pub_key)).map_err(fail)?;

    let evidence_db = RocksDb::open(config.db_dir().join("evidence.db")).map_err(fail)?;
    let evidence_pool = EvidencePool::new(evidence_db, &state);
    let evidence_reactor = EvidenceReactor::new(evidence_pool.clone());
    let evidence_for_node = evidence_pool.for_proposal();
    let waiter = app.waiter();
    let rpc_app = app.clone();
    let mempool = Mempool::new(config.mempool.clone(), app.clone()).map_err(fail)?;
    let wal_path = config.consensus.wal_file();
    let wal_to_prune = wal_path.clone();
    let node = Node::start_with_store_extras(
        config.consensus.clone(),
        pv,
        state,
        mempool,
        app,
        Arc::clone(&block_store),
        NodeExtras {
            wal_path: wal_path.is_file().then_some(wal_path),
            evidence: Some(evidence_for_node),
            tx_index: tx_for_reactors,
            events,
            wait_sync,
        },
    )
    .map_err(fail)?;
    let node_mempool = node.mempool();
    let mempool_reactor = MempoolReactor::from_shared(Arc::clone(&node_mempool));
    let consensus = ConsensusReactor::new_with_wait_sync(vec![node], wait_sync);
    let pex = PexReactor::new(
        AddrBook::open(config.p2p.addr_book_file()),
        node_key.clone(),
    );

    let mempool_desc = mempool_channels(config.mempool.max_tx_bytes);
    let consensus_desc = consensus_channels();
    let pex_desc = pex_channel_descriptors();
    let blockchain_desc = if fast_sync {
        blockchain_channels()
    } else {
        Vec::new()
    };
    let evidence_desc = evidence_channels();
    let content_desc = content_channels();
    let content_queue = Arc::new(ContentSendQueue::new());
    let channels = hex::encode(
        mempool_desc
            .iter()
            .chain(consensus_desc.iter())
            .chain(pex_desc.iter())
            .chain(blockchain_desc.iter())
            .chain(evidence_desc.iter())
            .chain(content_desc.iter())
            .map(|desc| desc.id)
            .collect::<Vec<_>>(),
    )
    .to_ascii_uppercase();

    let switch = Arc::new(Switch::new());
    let running = Arc::new(AtomicBool::new(true));
    let consensus_status = consensus.clone();
    let status_switch = Arc::clone(&switch);
    let content_app = rpc_app.clone();
    let status = Arc::new(NodeStatus {
        id: node_id,
        network: genesis.chain_id.as_str().to_owned(),
        listen_addr: config.p2p.laddr.clone(),
        moniker: config.base.moniker.clone(),
        rpc_address: config.rpc.laddr.clone(),
        channels,
        address: validator_address,
        pub_key: pub_key_json,
        voting_power,
        block_store: Arc::clone(&block_store),
        mempool: node_mempool,
        content_queue,
        waiter,
        commit_timeout: std_duration(config.rpc.timeout_broadcast_tx_commit),
        app: rpc_app,
        tx_index,
        subscriptions,
        genesis,
        state_store,
        switch: status_switch,
        consensus: consensus_status,
    });
    let content = ContentReactor::from_shared(content_app, Arc::clone(&status.content_queue));
    register(
        &switch,
        &consensus,
        &mempool_reactor,
        &pex,
        mempool_desc,
        consensus_desc,
        pex_desc,
    )?;
    if let Some(blockchain) = &blockchain {
        register_blockchain(&switch, blockchain, blockchain_desc)?;
    }
    register_evidence(&switch, &evidence_reactor, evidence_desc)?;
    register_content(&switch, &content, content_desc)?;

    let poll = spawn_poll(
        Arc::clone(&running),
        Arc::clone(&switch),
        PollReactors {
            consensus,
            mempool: mempool_reactor,
            pex,
            blockchain,
            evidence: evidence_reactor,
            content,
            restore_home,
        },
    );
    let prune = spawn_catch_up(
        Arc::clone(&running),
        Arc::clone(&block_store),
        tx_for_prune,
        wal_to_prune,
    );

    let process = NodeProcess {
        switch,
        running,
        poll: Some(poll),
        prune: Some(prune),
        status,
        rpc_addr: parse_tcp(&config.rpc.laddr)?,
    };
    process
        .switch
        .dial_persistent(&node_key, &config.p2p.persistent_peers)
        .map_err(fail)?;
    let p2p_bound = process
        .switch
        .listen(&node_key, &config.p2p.laddr)
        .map_err(fail)?;
    let p2p_addr = format!("tcp://{p2p_bound}");
    log_line(
        Level::Info,
        "p2p",
        "Listening",
        &[("addr", p2p_addr.as_str())],
    );
    Ok(process)
}

fn register(
    switch: &Arc<Switch>,
    consensus: &ConsensusReactor<AbciApp, AbciApp, RocksDb>,
    mempool: &MempoolReactor<AbciApp>,
    pex: &PexReactor,
    mempool_desc: Vec<eld_tendermint_p2p::ChannelDescriptor>,
    consensus_desc: Vec<eld_tendermint_p2p::ChannelDescriptor>,
    pex_desc: Vec<eld_tendermint_p2p::ChannelDescriptor>,
) -> Result<(), Error> {
    let mempool_cb = mempool.clone();
    let mempool_switch = Arc::downgrade(switch);
    switch
        .add_reactor("mempool", mempool_desc, move |peer_id, ch_id, bytes| {
            if mempool_cb.handle(peer_id, ch_id, &bytes) {
                return;
            }
            if let Some(switch) = mempool_switch.upgrade() {
                stop_bad_peer(&switch, peer_id);
            }
        })
        .map_err(fail)?;

    let consensus_cb = consensus.clone();
    let consensus_switch = Arc::downgrade(switch);
    switch
        .add_reactor("consensus", consensus_desc, move |peer_id, ch_id, bytes| {
            let Some(switch) = consensus_switch.upgrade() else {
                return;
            };
            if consensus_cb.handle(&switch, peer_id, ch_id, &bytes) {
                return;
            }
            stop_bad_peer(&switch, peer_id);
        })
        .map_err(fail)?;

    let pex_cb = pex.clone();
    let pex_switch = Arc::downgrade(switch);
    switch
        .add_reactor("pex", pex_desc, move |peer_id, _ch_id, bytes| {
            let Some(switch) = pex_switch.upgrade() else {
                return;
            };
            if !pex_cb.handle(&switch, peer_id, &bytes) {
                stop_bad_peer(&switch, peer_id);
            }
        })
        .map_err(fail)?;
    Ok(())
}

fn register_blockchain(
    switch: &Arc<Switch>,
    blockchain: &BlockchainReactor<AbciApp, RocksDb>,
    blockchain_desc: Vec<eld_tendermint_p2p::ChannelDescriptor>,
) -> Result<(), Error> {
    let blockchain_cb = blockchain.clone();
    let blockchain_switch = Arc::downgrade(switch);
    switch
        .add_reactor(
            "blockchain",
            blockchain_desc,
            move |peer_id, ch_id, bytes| {
                let Some(switch) = blockchain_switch.upgrade() else {
                    return;
                };
                if !blockchain_cb.handle(&switch, peer_id, ch_id, &bytes) {
                    stop_bad_peer(&switch, peer_id);
                }
            },
        )
        .map_err(fail)?;
    Ok(())
}

fn register_evidence(
    switch: &Arc<Switch>,
    evidence: &EvidenceReactor<RocksDb>,
    evidence_desc: Vec<eld_tendermint_p2p::ChannelDescriptor>,
) -> Result<(), Error> {
    let evidence_cb = evidence.clone();
    let evidence_switch = Arc::downgrade(switch);
    switch
        .add_reactor("evidence", evidence_desc, move |peer_id, ch_id, bytes| {
            let Some(switch) = evidence_switch.upgrade() else {
                return;
            };
            if !evidence_cb.handle(peer_id, ch_id, &bytes) {
                stop_bad_peer(&switch, peer_id);
            }
        })
        .map_err(fail)?;
    Ok(())
}

fn register_content(
    switch: &Arc<Switch>,
    content: &ContentReactor<AbciApp>,
    content_desc: Vec<eld_tendermint_p2p::ChannelDescriptor>,
) -> Result<(), Error> {
    let content_cb = content.clone();
    let content_switch = Arc::downgrade(switch);
    switch
        .add_reactor("content", content_desc, move |peer_id, ch_id, bytes| {
            let Some(switch) = content_switch.upgrade() else {
                return;
            };
            if !content_cb.handle(peer_id, ch_id, &bytes) {
                stop_bad_peer(&switch, peer_id);
            }
        })
        .map_err(fail)?;
    Ok(())
}

fn stop_bad_peer(switch: &Switch, peer_id: &str) {
    log_line(
        Level::Info,
        "p2p",
        "Peer stopped",
        &[("id", peer_id), ("err", "bad message")],
    );
    switch.stop_peer(peer_id);
}

fn spawn_catch_up(
    running: Arc<AtomicBool>,
    store: Arc<BlockStore<RocksDb>>,
    tx_index: Option<Arc<dyn IndexTxs>>,
    wal_path: PathBuf,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let interval = StorageConfig::CATCH_UP_PRUNE_INTERVAL;
        let step = Duration::from_secs(1);
        while running.load(Ordering::SeqCst) {
            let mut waited = Duration::ZERO;
            while waited < interval && running.load(Ordering::SeqCst) {
                thread::sleep(step.min(interval.saturating_sub(waited)));
                waited = waited.saturating_add(step);
            }
            if !running.load(Ordering::SeqCst) {
                break;
            }
            if let Err(err) = catch_up_prune(Arc::clone(&store), tx_index.clone()) {
                let err = err.to_string();
                log_line(
                    Level::Error,
                    "consensus",
                    "catch-up prune failed",
                    &[("err", err.as_str())],
                );
            }
            if let Some(header) = store.load_summary_header() {
                if let Err(err) = remove_wal_segments_before(&wal_path, header.end_height) {
                    let err = err.to_string();
                    log_line(
                        Level::Error,
                        "consensus",
                        "WAL segment prune failed",
                        &[("err", err.as_str())],
                    );
                }
            }
        }
    })
}

struct PollReactors {
    consensus: ConsensusReactor<AbciApp, AbciApp, RocksDb>,
    mempool: MempoolReactor<AbciApp>,
    pex: PexReactor,
    blockchain: Option<BlockchainReactor<AbciApp, RocksDb>>,
    evidence: EvidenceReactor<RocksDb>,
    content: ContentReactor<AbciApp>,
    restore_home: Option<std::path::PathBuf>,
}

/// Sleep after a poll that did useful work.
const POLL_BUSY_SLEEP: Duration = Duration::from_millis(10);
/// First idle sleep; grows with consecutive idle polls.
const POLL_IDLE_BASE_SLEEP: Duration = Duration::from_millis(10);
/// Cap on idle backoff so consensus timeouts are not overslept by much.
const POLL_IDLE_MAX_SLEEP: Duration = Duration::from_millis(200);

fn spawn_poll(
    running: Arc<AtomicBool>,
    switch: Arc<Switch>,
    mut reactors: PollReactors,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut idle_count = 0u32;
        while running.load(Ordering::SeqCst) {
            let mut any_work = false;
            if reactors.consensus.wait_sync() {
                if let Some(blockchain) = &reactors.blockchain {
                    any_work |= blockchain.poll(&switch);
                    if try_switch_to_consensus(&mut reactors) {
                        any_work = true;
                    }
                }
            } else {
                any_work |= reactors.consensus.poll(&switch);
                if let Some(blockchain) = &reactors.blockchain {
                    any_work |= blockchain.poll(&switch);
                }
            }
            any_work |= reactors.mempool.poll(&switch);
            any_work |= reactors.pex.poll(&switch);
            any_work |= reactors.evidence.poll(&switch);
            any_work |= reactors.content.poll(&switch);

            if any_work {
                idle_count = 0;
                thread::sleep(POLL_BUSY_SLEEP);
            } else {
                idle_count = idle_count.saturating_add(1);
                let extra_ms = u64::from(idle_count.saturating_mul(5));
                let sleep = (POLL_IDLE_BASE_SLEEP + Duration::from_millis(extra_ms))
                    .min(POLL_IDLE_MAX_SLEEP);
                thread::sleep(sleep);
            }
        }
    })
}

fn try_switch_to_consensus(reactors: &mut PollReactors) -> bool {
    let Some(blockchain) = &reactors.blockchain else {
        return false;
    };
    let Some((state, seen_commit)) = blockchain.ready_for_consensus() else {
        return false;
    };
    if let Err(err) = reactors.consensus.switch_to_consensus(state, &seen_commit) {
        let err_text = err.to_string();
        log_line(
            Level::Error,
            "consensus",
            "SwitchToConsensus failed",
            &[("err", err_text.as_str())],
        );
        return false;
    }
    log_line(
        Level::Info,
        "consensus",
        "starting consensus after fast sync",
        &[],
    );
    if let Some(home) = reactors.restore_home.take() {
        if let Err(err) = crate::disc_data::clear_restore_marker(&home) {
            let err_text = err.to_string();
            log_line(
                Level::Error,
                "main",
                "failed to clear restore marker after sync",
                &[("err", err_text.as_str())],
            );
        }
    }
    true
}

fn open_tx_index(config: &Config) -> Result<Option<Arc<TxIndex<RocksDb>>>, Error> {
    if config.tx_index.indexer == "null" {
        return Ok(None);
    }
    let db = RocksDb::open(config.db_dir().join("tx_index.db")).map_err(fail)?;
    Ok(Some(Arc::new(TxIndex::new(db))))
}

fn open_block_store(config: &Config) -> Result<Arc<BlockStore<RocksDb>>, Error> {
    let db_dir = config.db_dir();
    std::fs::create_dir_all(&db_dir).map_err(fail)?;
    let db = RocksDb::open(db_dir.join("blockstore")).map_err(fail)?;
    Ok(Arc::new(BlockStore::new(db)))
}

fn std_duration(duration: eld_tendermint_config::Duration) -> Duration {
    Duration::from_nanos(u64::try_from(duration.as_nanos()).unwrap_or(0))
}

fn open_state_store(config: &Config) -> Result<StateStore<RocksDb>, Error> {
    let db = RocksDb::open(config.db_dir().join("state")).map_err(fail)?;
    Ok(StateStore::new(db))
}

/// `dialRetryIntervalSeconds`. `mustConnect` is false, so a failed dial retries.
const DIAL_RETRY_INTERVAL: Duration = Duration::from_secs(3);

pub(crate) fn connect_app(proxy_app: &str) -> Result<AbciApp, Error> {
    log_line(
        Level::Info,
        "proxy",
        "Connecting to ABCI app",
        &[("proxy_app", proxy_app)],
    );
    let addr = proxy_app
        .strip_prefix("tcp://")
        .filter(|addr| !addr.is_empty())
        .ok_or_else(|| Error::new(format!("proxy_app is not tcp: {proxy_app}")))?;
    // `multiAppConn.OnStart` order: query, snapshot, mempool, consensus.
    // Each dial is `socketClient.OnStart` with `mustConnect == false`.
    // Content is its own dial to the same address. The first request on it is `RequestContent`.
    let mut query = dial_abci(proxy_app, addr, "query");
    let snapshot = dial_abci(proxy_app, addr, "snapshot");
    let mempool = dial_abci(proxy_app, addr, "mempool");
    let consensus = dial_abci(proxy_app, addr, "consensus");
    let content = dial_abci(proxy_app, addr, "content");
    let info = match query.info(info_request()) {
        Ok(info) => info,
        Err(err) => return Err(abci_failed(err)),
    };
    let app_version = info.app_version.to_string();
    let last_block_height = info.last_block_height.to_string();
    log_line(
        Level::Info,
        "consensus",
        "ABCI Handshake",
        &[
            ("app_version", app_version.as_str()),
            ("last_block_height", last_block_height.as_str()),
        ],
    );
    let app_hash = upper_hex(&info.last_block_app_hash);
    log_line(
        Level::Info,
        "consensus",
        "Completed ABCI Handshake - Tendermint and App are synced",
        &[
            ("appHeight", last_block_height.as_str()),
            ("appHash", app_hash.as_str()),
        ],
    );
    Ok(AbciApp::new_remote(
        query, snapshot, mempool, consensus, content,
    ))
}

fn dial_abci(proxy_app: &str, addr: &str, connection: &'static str) -> SocketClient {
    loop {
        match SocketClient::connect(addr) {
            Ok(client) => return client,
            Err(err) => {
                let reason = err.to_string();
                let message = format!(
                    "abci.socketClient failed to connect to {proxy_app}. Retrying after 3s..."
                );
                log_line(
                    Level::Error,
                    "abci-client",
                    &message,
                    &[("connection", connection), ("err", reason.as_str())],
                );
                thread::sleep(DIAL_RETRY_INTERVAL);
            }
        }
    }
}

fn abci_failed(err: impl std::fmt::Display) -> Error {
    let failed = fail(err);
    let reason = failed.to_string();
    log_line(
        Level::Error,
        "proxy",
        "ABCI connection failed",
        &[("err", reason.as_str())],
    );
    failed
}

fn parse_tcp(laddr: &str) -> Result<SocketAddr, Error> {
    let addr = laddr
        .strip_prefix("tcp://")
        .ok_or_else(|| Error::new(format!("listen address is not tcp: {laddr}")))?;
    addr.parse()
        .map_err(|_| Error::new(format!("invalid listen address: {laddr}")))
}

fn command_from_args() -> Result<Command, Error> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        return Err(Error::new(
            "usage: eld-tendermint <start|unsafe-reset-all> [--home <dir>]",
        ));
    };
    match command.as_str() {
        "start" => parse_start(args),
        "unsafe-reset-all" => parse_reset(args),
        _ => Err(Error::new(format!("unknown command {command}"))),
    }
}

fn parse_start(mut args: impl Iterator<Item = String>) -> Result<Command, Error> {
    let mut home = None;
    let mut proxy_app = None;
    while let Some(arg) = args.next() {
        if arg == "--home" {
            home = Some(require_value(&mut args, "--home")?);
        } else if let Some(value) = arg.strip_prefix("--home=") {
            home = Some(non_empty(value, "--home")?);
        } else if arg == "--proxy-app" {
            proxy_app = Some(require_value(&mut args, "--proxy-app")?);
        } else if let Some(value) = arg.strip_prefix("--proxy-app=") {
            proxy_app = Some(non_empty(value, "--proxy-app")?);
        } else {
            return Err(Error::new(format!("unknown argument {arg}")));
        }
    }
    let home = resolve_home(home.as_deref()).map_err(fail)?;
    Ok(Command::Start { home, proxy_app })
}

fn parse_reset(mut args: impl Iterator<Item = String>) -> Result<Command, Error> {
    let mut home = None;
    let mut keep_addr_book = false;
    while let Some(arg) = args.next() {
        if arg == "--home" {
            home = Some(require_value(&mut args, "--home")?);
        } else if let Some(value) = arg.strip_prefix("--home=") {
            home = Some(non_empty(value, "--home")?);
        } else if arg == "--keep-addr-book" {
            keep_addr_book = true;
        } else {
            return Err(Error::new(format!("unknown argument {arg}")));
        }
    }
    let home = resolve_home(home.as_deref()).map_err(fail)?;
    Ok(Command::UnsafeResetAll {
        home,
        keep_addr_book,
    })
}

fn require_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, Error> {
    match args.next() {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(Error::new(format!("missing value for {flag}"))),
    }
}

fn non_empty(value: &str, flag: &str) -> Result<String, Error> {
    if value.is_empty() {
        Err(Error::new(format!("missing value for {flag}")))
    } else {
        Ok(value.to_owned())
    }
}

#[cfg(test)]
pub(crate) static LOG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{SystemTime, UNIX_EPOCH};

    use eld_tendermint_privval::FilePV;
    use eld_tendermint_state::make_genesis_state;
    use eld_tendermint_store::Db;
    use eld_tendermint_types::{GenesisDoc, set_log_capture};

    use super::{RocksDb, StateStore};
    use crate::boot_mode::{BootMode, detect_boot_mode};
    use crate::disc_data::DiscDataFinder;

    fn lock() -> MutexGuard<'static, ()> {
        super::LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    struct Capture(Arc<Mutex<String>>);

    impl Capture {
        fn start() -> Self {
            let buf = Arc::new(Mutex::new(String::new()));
            set_log_capture(Some(Arc::clone(&buf)));
            Self(buf)
        }

        fn text(&self) -> String {
            self.0.lock().unwrap().clone()
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            set_log_capture(None);
        }
    }

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("eld-tm-start-{nanos}-{name}"));
            fs::create_dir_all(path.join("config")).unwrap();
            fs::create_dir_all(path.join("data")).unwrap();
            fs::write(
                path.join("config/config.toml"),
                b"moniker = \"restore-stub\"\n",
            )
            .unwrap();
            Self(path)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const GENESIS: &str = r#"{
        "genesis_time": "2019-10-13T16:14:44Z",
        "chain_id": "test-chain-QDKdJr",
        "initial_height": "1",
        "consensus_params": null,
        "validators": [{
            "pub_key":{"type":"tendermint/PubKeyEd25519","value":"AT/+aaL1eB0477Mud9JMm8Sh8BIvOYlPGC9KkIUmFaE="},
            "power":"10",
            "name":""
        }],
        "app_hash":""
    }"#;

    #[test]
    fn empty_home_is_fresh() {
        let _guard = lock();
        let home = TempHome::new("empty");
        let pv = FilePV::load_or_gen_file_pv(
            home.0.join("config/priv_validator_key.json"),
            home.0.join("data/priv_validator_state.json"),
        )
        .unwrap();
        assert_eq!(pv.last_sign_state.height, 0);
        assert!(
            !DiscDataFinder::new(&home.0)
                .run()
                .unwrap()
                .suggests_restore()
        );
        assert!(matches!(
            detect_boot_mode(&home.0).unwrap(),
            BootMode::Fresh
        ));
    }

    #[test]
    fn residual_data_selects_restore() {
        let _guard = lock();
        let home = TempHome::new("residual");
        write_state(&home, 7);
        write_block_height(&home, 1, 4);
        fs::create_dir_all(home.0.join("data/cs.wal")).unwrap();
        fs::write(home.0.join("data/cs.wal/wal"), b"wal").unwrap();
        fs::write(home.0.join("restore_in_progress"), b"marker").unwrap();
        write_privval(&home, 12, 1, 2);
        fs::create_dir_all(home.0.join("data/evidence.db")).unwrap();

        let buf = Capture::start();
        let mode = detect_boot_mode(&home.0).unwrap();

        assert!(matches!(mode, BootMode::Restore));
        let text = buf.text();
        assert!(
            text.contains("detected=restore") && text.contains("using=restore"),
            "{text}"
        );
        assert!(text.contains("marker"), "{text}");
        assert!(text.contains("state=7"), "{text}");
        assert!(text.contains("blocks=4/1"), "{text}");
        assert!(text.contains("privval=12/1/2"), "{text}");
        assert!(text.contains("wal"), "{text}");
        assert!(text.contains("evidence.db"), "{text}");
    }

    #[test]
    fn goleveldb_blockstore_selects_restore() {
        let _guard = lock();
        let home = TempHome::new("golevel");
        let dir = home.0.join("data/blockstore");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("CURRENT"), b"MANIFEST-000001\n").unwrap();
        fs::write(dir.join("LOG"), b"log\n").unwrap();
        fs::write(dir.join("000001.ldb"), b"x").unwrap();

        let buf = Capture::start();
        let mode = detect_boot_mode(&home.0).unwrap();
        assert!(matches!(mode, BootMode::Restore));
        let text = buf.text();
        assert!(text.contains("detected=restore"), "{text}");
        assert!(text.contains("using=restore"), "{text}");
        assert!(text.contains("blockstore-unreadable"), "{text}");
    }

    fn write_privval(home: &TempHome, height: i64, round: i32, step: i8) {
        let mut pv = FilePV::load_or_gen_file_pv(
            home.0.join("config/priv_validator_key.json"),
            home.0.join("data/priv_validator_state.json"),
        )
        .unwrap();
        pv.last_sign_state.height = height;
        pv.last_sign_state.round = round;
        pv.last_sign_state.step = step;
        pv.save_state().unwrap();
    }

    fn write_state(home: &TempHome, height: i64) {
        let mut genesis = GenesisDoc::from_json(GENESIS.as_bytes()).unwrap();
        let mut state = make_genesis_state(&mut genesis).unwrap();
        state.last_block_height = height;
        let db = RocksDb::open(home.0.join("data/state")).unwrap();
        StateStore::new(db).save(&state).unwrap();
    }

    fn write_block_height(home: &TempHome, base: i64, height: i64) {
        let db = RocksDb::open(home.0.join("data/blockstore")).unwrap();
        // `tendermint.store.BlockStoreState`: field 1 base, field 2 height, both varints.
        let bytes = [
            0x08,
            u8::try_from(base).unwrap(),
            0x10,
            u8::try_from(height).unwrap(),
        ];
        db.set_sync(b"blockStore", &bytes).unwrap();
    }
}
