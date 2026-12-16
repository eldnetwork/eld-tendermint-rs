//! ABCI handshake lines shared by the socket app and the in-process app.

use eld_tendermint_proto::abci::ResponseInfo;
use eld_tendermint_types::{Level, log_line, upper_hex};

/// `ABCI Handshake` and `Completed ABCI Handshake` after `Info`.
pub(crate) fn log_abci_handshake(info: &ResponseInfo) {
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
}
