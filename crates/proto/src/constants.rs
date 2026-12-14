//! Content-channel size limits shared with the ABCI app.
//!
//! Keep these next to the content prost types so the app can depend on
//! `eld-tendermint-proto` alone and not pull the content reactor.

/// Largest blob a push or response may carry. Pinboard messages stop at 1 MiB.
pub const MAX_BLOB_BYTES: usize = 1024 * 1024;
