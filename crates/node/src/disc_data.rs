//! Scan a Tendermint home for chain data left on disc.

use std::fs;
use std::io;
use std::path::Path;

use eld_tendermint_config::{Config, load_home};
use eld_tendermint_state::StateStore;
use eld_tendermint_store::{BlockStore, RocksDb};
use eld_tendermint_types::{Level, log_line};
use serde::Deserialize;

use crate::error::{Error, fail};

/// Marker file from the restore protocol. Outside `db_dir`, so a wipe leaves it.
const RESTORE_MARKER: &str = "restore_in_progress";

/// Path of `$TMHOME/restore_in_progress`.
pub(crate) fn restore_marker_path(home: &Path) -> std::path::PathBuf {
    home.join(RESTORE_MARKER)
}

/// Write the restore marker before wipe/fetch. Leave it until `PreparedNode` is ready.
///
/// # Errors
///
/// Returns an error when the marker file cannot be created.
pub(crate) fn write_restore_marker(home: &Path) -> Result<(), Error> {
    let path = restore_marker_path(home);
    fs::write(&path, b"restore\n").map_err(|err| {
        Error::new(format!(
            "failed to write restore marker {}: {err}",
            path.display()
        ))
    })
}

/// Remove the restore marker after a successful `PreparedNode`.
///
/// Missing file is fine (idempotent).
///
/// # Errors
///
/// Returns an error when an existing marker cannot be removed.
#[allow(dead_code)] // Cleared when prepare_restore returns PreparedNode.
pub(crate) fn clear_restore_marker(home: &Path) -> Result<(), Error> {
    let path = restore_marker_path(home);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::new(format!(
            "failed to remove restore marker {}: {err}",
            path.display()
        ))),
    }
}

/// Data found on disc that helps decide the startup mode.
pub(crate) enum DiscData {
    /// `$TMHOME/restore_in_progress`. Outside `db_dir`, so a wipe leaves it.
    Marker,
    /// `stateKey` in the state DB. `height` is `last_block_height`.
    State { height: i64 },
    /// Blockstore with a non-zero base or height.
    Blocks { base: i64, height: i64 },
    /// Summary header under `SH:` in the blockstore.
    Summary { end_height: i64 },
    /// `priv_validator_state.json` with a non-zero height, round, or step.
    PrivValidator { height: i64, round: i32, step: i8 },
    /// Consensus WAL file (`cs.wal`).
    Wal,
    /// A leftover directory such as `evidence.db`, `tx_index.db`, or Go `blockstore.db`.
    DataDir { name: &'static str },
    /// State DB, blockstore, or privval path that exists but could not be opened or
    /// parsed. Same paths as `State`, `Blocks`, and `PrivValidator`.
    Unreadable { name: &'static str },
}

impl DiscData {
    fn token(&self) -> String {
        match self {
            Self::Marker => "marker".to_owned(),
            Self::State { height } => format!("state={height}"),
            Self::Blocks { base, height } => format!("blocks={height}/{base}"),
            Self::Summary { end_height } => format!("summary={end_height}"),
            Self::PrivValidator {
                height,
                round,
                step,
            } => {
                format!("privval={height}/{round}/{step}")
            }
            Self::Wal => "wal".to_owned(),
            Self::DataDir { name } => (*name).to_owned(),
            Self::Unreadable { name } => format!("{name}-unreadable"),
        }
    }
}

/// Chain data found on disc for this home.
pub(crate) struct DiscDataFindings {
    items: Vec<DiscData>,
}

impl DiscDataFindings {
    fn new() -> Self {
        Self { items: Vec::new() }
    }

    fn push(&mut self, disc_data: DiscData) {
        self.items.push(disc_data);
    }

    /// True when the home has chain data that would select Restore.
    pub(crate) fn suggests_restore(&self) -> bool {
        !self.items.is_empty()
    }
}

impl std::fmt::Display for DiscDataFindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.items.is_empty() {
            return f.write_str("none");
        }
        for (index, disc_data) in self.items.iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            f.write_str(&disc_data.token())?;
        }
        Ok(())
    }
}

enum OpenedDb {
    Missing,
    Db(RocksDb),
    Failed,
}

/// Scans a home for chain data left on disc.
pub(crate) struct DiscDataFinder<'a> {
    home: &'a Path,
}

impl<'a> DiscDataFinder<'a> {
    pub(crate) fn new(home: &'a Path) -> Self {
        Self { home }
    }

    /// Load the home config and collect every disc finding.
    ///
    /// Does not create a database.
    ///
    /// # Errors
    ///
    /// Returns an error when the home config cannot be loaded.
    pub(crate) fn run(self) -> Result<DiscDataFindings, Error> {
        let config = load_home(self.home).map_err(fail)?;
        let mut findings = DiscDataFindings::new();
        self.scan_marker(&mut findings);
        self.scan_state(&config, &mut findings);
        self.scan_blocks(&config, &mut findings);
        self.scan_privval(&config, &mut findings);
        self.scan_wal(&config, &mut findings);
        self.note_path(
            "evidence.db",
            &config.db_dir().join("evidence.db"),
            &mut findings,
        );
        self.note_path(
            "tx_index.db",
            &config.db_dir().join("tx_index.db"),
            &mut findings,
        );
        self.note_path(
            "blockstore.db",
            &config.db_dir().join("blockstore.db"),
            &mut findings,
        );
        Ok(findings)
    }

    fn scan_marker(&self, findings: &mut DiscDataFindings) {
        if self.home.join(RESTORE_MARKER).is_file() {
            findings.push(DiscData::Marker);
        }
    }

    fn scan_state(&self, config: &Config, findings: &mut DiscDataFindings) {
        match open_if_present("state", &config.db_dir().join("state")) {
            OpenedDb::Missing => {}
            OpenedDb::Failed => findings.push(DiscData::Unreadable { name: "state" }),
            OpenedDb::Db(db) => {
                if let Some(state) = StateStore::new(db).load() {
                    findings.push(DiscData::State {
                        height: state.last_block_height,
                    });
                }
            }
        }
    }

    fn scan_blocks(&self, config: &Config, findings: &mut DiscDataFindings) {
        match open_if_present("blockstore", &config.db_dir().join("blockstore")) {
            OpenedDb::Missing => {}
            OpenedDb::Failed => findings.push(DiscData::Unreadable { name: "blockstore" }),
            OpenedDb::Db(db) => {
                let store = BlockStore::new(db);
                let height = store.height();
                let base = store.base();
                if height > 0 || base > 0 {
                    findings.push(DiscData::Blocks { base, height });
                }
                if let Some(header) = store.load_summary_header() {
                    findings.push(DiscData::Summary {
                        end_height: header.end_height,
                    });
                }
            }
        }
    }

    fn scan_privval(&self, config: &Config, findings: &mut DiscDataFindings) {
        let path = config.priv_validator_state_file();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return,
            Err(err) => {
                log_unreadable("privval", &err);
                findings.push(DiscData::Unreadable { name: "privval" });
                return;
            }
        };
        let state: LastSignFile = match serde_json::from_slice(&bytes) {
            Ok(state) => state,
            Err(err) => {
                log_unreadable("privval", &err);
                findings.push(DiscData::Unreadable { name: "privval" });
                return;
            }
        };
        if state.height == 0 && state.round == 0 && state.step == 0 {
            return;
        }
        findings.push(DiscData::PrivValidator {
            height: state.height,
            round: state.round,
            step: state.step,
        });
    }

    fn scan_wal(&self, config: &Config, findings: &mut DiscDataFindings) {
        if config.consensus.wal_file().exists() {
            findings.push(DiscData::Wal);
        }
    }

    fn note_path(&self, name: &'static str, path: &Path, findings: &mut DiscDataFindings) {
        if path.exists() {
            findings.push(DiscData::DataDir { name });
        }
    }
}

fn log_unreadable(name: &str, err: &impl std::fmt::Display) {
    let detail = err.to_string();
    log_line(
        Level::Error,
        "main",
        "chain data could not be read",
        &[("name", name), ("err", detail.as_str())],
    );
}

fn open_if_present(name: &str, path: &Path) -> OpenedDb {
    if !path.exists() {
        return OpenedDb::Missing;
    }
    match fs::read_dir(path) {
        Ok(mut entries) => {
            if entries.next().is_none() {
                return OpenedDb::Missing;
            }
        }
        Err(err) => {
            log_unreadable(name, &err);
            return OpenedDb::Failed;
        }
    }
    match RocksDb::open(path) {
        Ok(db) => OpenedDb::Db(db),
        Err(err) => {
            log_unreadable(name, &err);
            OpenedDb::Failed
        }
    }
}

#[derive(Deserialize)]
struct LastSignFile {
    #[serde(deserialize_with = "de_height")]
    height: i64,
    #[serde(default)]
    round: i32,
    #[serde(default)]
    step: i8,
}

fn de_height<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let text = String::deserialize(deserializer)?;
    text.parse().map_err(serde::de::Error::custom)
}
