//! Boot-mode choice for node startup.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eld_tendermint_config::Config;
use eld_tendermint_p2p::NodeKey;
use eld_tendermint_privval::PrivValidator;
use eld_tendermint_state::{State, StateStore};
use eld_tendermint_store::{BlockStore, RocksDb};
use eld_tendermint_types::{GenesisDoc, Level, log_line};

use crate::app::AbciApp;
use crate::disc_data::DiscDataFinder;
use crate::error::Error;

/// Local to `boot`. Not stored on the node or a reactor.
///
/// `Running` holds the stores after `load_or_init_chain`. The enum is larger
/// than its unit variants because that value is moved once into reactor start.
#[allow(clippy::large_enum_variant)]
pub(crate) enum BootMode {
    Fresh,
    /// Residual chain data on disc. Wipes, fetches a summary, restores the app,
    /// installs TM state, and becomes [`BootMode::Running`].
    Restore,
    Running(PreparedNode),
}

impl BootMode {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Restore => "restore",
            Self::Running(_) => "running",
        }
    }
}

/// What `boot` holds once chain state is loaded.
pub(crate) struct PreparedNode {
    pub(crate) config: Config,
    pub(crate) genesis: GenesisDoc,
    pub(crate) node_key: NodeKey,
    pub(crate) node_id: String,
    pub(crate) pv: Box<dyn PrivValidator>,
    pub(crate) block_store: Arc<BlockStore<RocksDb>>,
    pub(crate) state_store: Arc<StateStore<RocksDb>>,
    pub(crate) app: AbciApp,
    pub(crate) state: State,
    /// When set, clear `restore_in_progress` only after fast sync hands off to consensus.
    pub(crate) restore_home: Option<PathBuf>,
}

/// Scans the home and selects Fresh or Restore.
///
/// Restore when residual chain data is present. Reading the home does not
/// create a database. Never returns [`BootMode::Running`].
///
/// # Errors
///
/// Returns an error when the home config cannot be loaded.
pub(crate) fn detect_boot_mode(home: &Path) -> Result<BootMode, Error> {
    let findings = DiscDataFinder::new(home).run()?;
    let mode = if findings.suggests_restore() {
        BootMode::Restore
    } else {
        BootMode::Fresh
    };
    let text = findings.to_string();
    log_line(
        Level::Info,
        "main",
        "detected boot mode",
        &[
            ("detected", mode.label()),
            ("using", mode.label()),
            ("residual", text.as_str()),
        ],
    );
    Ok(mode)
}
