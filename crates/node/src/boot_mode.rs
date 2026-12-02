//! Boot-mode choice for node startup.

use std::path::Path;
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
    /// Only when `ELD_TM_FORCE_RESTORE` is set. The stub wipes, then returns an
    /// error. Summary fetch and state install are not implemented.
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
}

/// `ELD_TM_FORCE_RESTORE`. `1` or `true` selects Restore. Otherwise startup uses Fresh.
pub(crate) const FORCE_RESTORE_ENV: &str = "ELD_TM_FORCE_RESTORE";

/// Scans the home and logs what was found. The returned mode ignores that
/// disc data: Fresh unless `force_restore` is set. Detection will drive the
/// return value once Restore can wipe, fetch a summary, and install state.
///
/// Reading the home does not create a database. Never returns
/// [`BootMode::Running`]. The caller reads [`FORCE_RESTORE_ENV`] and passes it
/// as `force_restore`.
///
/// # Errors
///
/// Returns an error when the home config cannot be loaded.
pub(crate) fn detect_boot_mode(home: &Path, force_restore: bool) -> Result<BootMode, Error> {
    let findings = DiscDataFinder::new(home).run()?;
    let detected = if findings.suggests_restore() {
        BootMode::Restore
    } else {
        BootMode::Fresh
    };
    let using = if force_restore {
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
            ("detected", detected.label()),
            ("using", using.label()),
            ("residual", text.as_str()),
        ],
    );
    Ok(using)
}

/// Reads [`FORCE_RESTORE_ENV`]. True when the value is `1` or `true`.
pub(crate) fn check_force_restore() -> bool {
    std::env::var(FORCE_RESTORE_ENV).is_ok_and(|value| {
        let value = value.trim();
        value == "1" || value.eq_ignore_ascii_case("true")
    })
}
