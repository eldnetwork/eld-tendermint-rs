//! Restore path after wipe: fetch a peer summary over RPC, write `SH:` / `SB:`,
//! fetch and store the summary end-height block, send `RestoreAppState` to the
//! local app, install TM state, return [`PreparedNode`].
//!
//! The start-mode choice lives in `node`.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use eld_tendermint_config::{Config, load_home};
use eld_tendermint_p2p::NodeKey;
use eld_tendermint_privval::{FilePV, PrivValidator, RemoteSigner};
use eld_tendermint_proto::abci::RequestRestoreAppState;
use eld_tendermint_state::{StateStore, make_summary_state};
use eld_tendermint_store::{BlockStore, RocksDb};
use eld_tendermint_types::{Level, SummaryBody, SummaryHeader, log_line};

use crate::anchor_block_fetch::fetch_anchor_block;
use crate::app::AbciApp;
use crate::boot_mode::PreparedNode;
use crate::disc_data::write_restore_marker;
use crate::error::{Error, fail};
use crate::node::connect_app;
use crate::summary_fetch::fetch_verified_summary;

/// Wipe residual chain data, fetch a verified summary, restore the app, install
/// TM `stateKey` and the end-height block, and return a [`PreparedNode`].
///
/// # Errors
///
/// Returns an error when wipe, fetch, ABCI restore, or state install fails.
/// The restore marker is left in place so the next start retries.
pub(crate) fn prepare_restore(home: &Path, proxy_app: Option<&str>) -> Result<PreparedNode, Error> {
    log_line(Level::Info, "main", "restore path entered", &[]);
    write_restore_marker(home)?;
    let mut config = load_home(home).map_err(fail)?;
    if let Some(proxy_app) = proxy_app {
        config.base.proxy_app = proxy_app.to_owned();
    }
    let state_path = config.priv_validator_state_file();
    let saved_state = read_if_file(&state_path)?;
    crate::reset::unsafe_reset_all(home, true)?;
    if let Some(bytes) = saved_state {
        write_privval_state(&state_path, &bytes)?;
    }

    let genesis = config.load_genesis().map_err(fail)?;
    let node_key = NodeKey::load(config.node_key_file()).map_err(fail)?;
    let node_id = node_key.id().map_err(fail)?;
    let (header, body, peer) =
        fetch_verified_summary(&config, &node_id, &node_key, genesis.chain_id.as_str())?;

    let block_store = open_block_store(&config)?;
    block_store.save_summary(&header, &body).map_err(fail)?;
    let end_height = header.end_height.to_string();
    let body_bytes = body.state_snapshot.len().to_string();
    log_line(
        Level::Info,
        "main",
        "restore summary written",
        &[
            ("end_height", end_height.as_str()),
            ("body_bytes", body_bytes.as_str()),
        ],
    );

    let anchor = fetch_anchor_block(&peer, &header)?;
    block_store
        .save_anchor_block(
            &header,
            &anchor.block,
            &anchor.block_id,
            &anchor.seen_commit,
        )
        .map_err(fail)?;
    let end_height = header.end_height.to_string();
    log_line(
        Level::Info,
        "main",
        "restore anchor block written",
        &[("end_height", end_height.as_str())],
    );

    let app = connect_app(&config.base.proxy_app)?;
    send_restore_app_state(&app, &header, &body, genesis.chain_id.as_str())?;

    let state = make_summary_state(
        &header,
        genesis.chain_id.clone(),
        genesis.initial_height,
        anchor.block.header.time,
    )
    .map_err(fail)?;
    let state_store = Arc::new(open_state_store(&config)?);
    state_store.save(&state).map_err(fail)?;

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

    let end_height = header.end_height.to_string();
    let app_hash = hex::encode(header.app_hash.as_bytes());
    log_line(
        Level::Info,
        "main",
        "restore prepared node ready",
        &[
            ("end_height", end_height.as_str()),
            ("app_hash", app_hash.as_str()),
        ],
    );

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
        restore_home: Some(home.to_path_buf()),
    })
}

fn open_block_store(config: &Config) -> Result<Arc<BlockStore<RocksDb>>, Error> {
    let db_dir = config.db_dir();
    fs::create_dir_all(&db_dir).map_err(fail)?;
    let db = RocksDb::open(db_dir.join("blockstore")).map_err(fail)?;
    Ok(Arc::new(BlockStore::new(db)))
}

fn open_state_store(config: &Config) -> Result<StateStore<RocksDb>, Error> {
    let db = RocksDb::open(config.db_dir().join("state")).map_err(fail)?;
    Ok(StateStore::new(db))
}

/// Send `RestoreAppState` on the snapshot socket of an already-connected app.
fn send_restore_app_state(
    app: &AbciApp,
    header: &SummaryHeader,
    body: &SummaryBody,
    chain_id: &str,
) -> Result<(), Error> {
    let request = RequestRestoreAppState {
        height: header.end_height,
        app_hash: header.app_hash.as_bytes().to_vec().into(),
        appstate: body.state_snapshot.clone().into(),
        chain_id: chain_id.to_owned(),
    };
    let response = app
        .restore_app_state(request)
        .map_err(|err| Error::new(format!("RestoreAppState ABCI call failed: {err}")))?;
    if response.code != 0 {
        return Err(Error::new(format!(
            "RestoreAppState failed: code={} log={}",
            response.code, response.log
        )));
    }
    if response.app_hash.as_ref() != header.app_hash.as_bytes().as_slice() {
        return Err(Error::new(format!(
            "RestoreAppState app_hash mismatch: response={} expected={}",
            hex::encode(&response.app_hash),
            hex::encode(header.app_hash.as_bytes())
        )));
    }
    let end_height = header.end_height.to_string();
    let app_hash = hex::encode(header.app_hash.as_bytes());
    log_line(
        Level::Info,
        "main",
        "restore app state applied",
        &[
            ("end_height", end_height.as_str()),
            ("app_hash", app_hash.as_str()),
        ],
    );
    Ok(())
}

fn read_if_file(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::new(format!(
            "failed to read {}: {err}",
            path.display()
        ))),
    }
}

fn write_privval_state(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| Error::new(format!("failed to create {}: {err}", parent.display())))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|err| Error::new(format!("failed to open {}: {err}", path.display())))?;
    file.write_all(bytes)
        .map_err(|err| Error::new(format!("failed to write {}: {err}", path.display())))?;
    file.sync_all()
        .map_err(|err| Error::new(format!("failed to sync {}: {err}", path.display())))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{SystemTime, UNIX_EPOCH};

    use eld_tendermint_config::load_home;
    use eld_tendermint_crypto::{PrivKey, sum};
    use eld_tendermint_privval::FilePV;
    use eld_tendermint_store::{BlockStore, RocksDb};
    use eld_tendermint_types::{
        ConsensusParams, Hash, PartSetHeader, SummaryBody, SummaryHeader, SummaryInput, Validator,
        ValidatorSet, set_log_capture,
    };

    use super::prepare_restore;
    use crate::disc_data::restore_marker_path;

    fn lock() -> MutexGuard<'static, ()> {
        crate::node::LOG_TEST_LOCK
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
            let path = std::env::temp_dir().join(format!("eld-tm-restore-{nanos}-{name}"));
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

    #[test]
    fn prepare_restore_wipes_chain_data_and_keeps_privval_height() {
        let _guard = lock();
        let home = TempHome::new("wipe");
        let mut pv = FilePV::load_or_gen_file_pv(
            home.0.join("config/priv_validator_key.json"),
            home.0.join("data/priv_validator_state.json"),
        )
        .unwrap();
        pv.last_sign_state.height = 15;
        pv.last_sign_state.round = 2;
        pv.last_sign_state.step = 3;
        pv.save_state().unwrap();
        let _ = eld_tendermint_p2p::NodeKey::load_or_gen(home.0.join("config/node_key.json"));
        fs::write(
            home.0.join("config/genesis.json"),
            br#"{"genesis_time":"2020-01-01T00:00:00Z","chain_id":"restore-test","initial_height":"1","validators":[]}"#,
        )
        .unwrap();
        let blockstore = home.0.join("data/blockstore");
        fs::create_dir_all(&blockstore).unwrap();
        fs::write(blockstore.join("IDENTITY"), b"rocks").unwrap();
        fs::write(home.0.join("data/cs.wal"), b"wal").unwrap();
        fs::write(
            home.0.join("config/addrbook.json"),
            b"{\"key\":\"keep\",\"addrs\":[]}\n",
        )
        .unwrap();
        let genesis = home.0.join("config/genesis.json");

        let buf = Capture::start();
        let message = match prepare_restore(&home.0, None) {
            Ok(_) => panic!("expected restore to fail without peers"),
            Err(err) => err.to_string(),
        };
        assert!(
            buf.text().contains("restore path entered"),
            "{}",
            buf.text()
        );
        assert!(
            message.contains("restore summary fetch failed: no peers")
                || message.contains("RestoreAppState"),
            "{message}"
        );
        assert!(
            restore_marker_path(&home.0).is_file(),
            "restore marker should remain after failure"
        );
        assert!(!blockstore.exists());
        assert!(!home.0.join("data/cs.wal").exists());
        assert_eq!(
            fs::read(home.0.join("config/addrbook.json")).unwrap(),
            b"{\"key\":\"keep\",\"addrs\":[]}\n"
        );
        assert!(genesis.exists());
        let pv = FilePV::load(
            home.0.join("config/priv_validator_key.json"),
            home.0.join("data/priv_validator_state.json"),
        )
        .unwrap();
        assert_eq!(pv.last_sign_state.height, 15);
        assert_eq!(pv.last_sign_state.round, 2);
        assert_eq!(pv.last_sign_state.step, 3);
    }

    fn sample_summary() -> (SummaryHeader, SummaryBody) {
        let key = PrivKey::generate();
        let pub_key = key.public_key().unwrap();
        let validator = Validator::new(pub_key, 10);
        let validators = ValidatorSet::new(vec![validator]).unwrap();
        let body = SummaryBody {
            state_snapshot: b"snapshot-bytes".to_vec(),
        };
        let header = SummaryHeader::build(
            SummaryInput {
                end_height: 40,
                last_block_id: eld_tendermint_types::BlockId {
                    hash: sum(b"block").to_vec(),
                    part_set_header: PartSetHeader {
                        total: 1,
                        hash: sum(b"parts").to_vec(),
                    },
                },
                last_results_hash: Hash::from_array(sum(b"results")),
                app_hash: Hash::from_array(sum(b"app")),
                last_height_validators_changed: 1,
                last_height_consensus_params_changed: 1,
                validators: validators.copy(),
                next_validators: validators,
                consensus_params: ConsensusParams::default_params(),
            },
            &body.state_snapshot,
        )
        .unwrap();
        (header, body)
    }

    #[test]
    fn write_summary_and_anchor_sets_base_after_end_height() {
        let _guard = lock();
        let home = TempHome::new("write-summary");
        let _ = eld_tendermint_p2p::NodeKey::load_or_gen(home.0.join("config/node_key.json"));
        fs::write(
            home.0.join("config/genesis.json"),
            br#"{"genesis_time":"2020-01-01T00:00:00Z","chain_id":"restore-test","initial_height":"1","validators":[]}"#,
        )
        .unwrap();
        let config = load_home(&home.0).unwrap();
        let (header, body) = sample_summary();

        let db_dir = config.db_dir();
        fs::create_dir_all(&db_dir).unwrap();
        let db = RocksDb::open(db_dir.join("blockstore")).unwrap();
        let store = BlockStore::new(db);
        store.save_summary(&header, &body).expect("save summary");
        store
            .install_summary_anchor(header.end_height)
            .expect("anchor");

        assert_eq!(store.height(), 40);
        assert_eq!(store.base(), 41);
        assert!(store.load_summary_header().is_some());
        assert!(store.load_summary_body().is_some());
    }
}
