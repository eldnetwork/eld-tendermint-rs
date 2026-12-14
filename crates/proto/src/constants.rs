//! Values shared with the ABCI app without pulling Tendermint reactors.
//!
//! Keep these next to the prost types so `eld-chain` `node_app` can depend on
//! `eld-tendermint-proto` alone.

/// Largest blob a push or response may carry. Pinboard messages stop at 1 MiB.
pub const MAX_BLOB_BYTES: usize = 1024 * 1024;

/// Epoch length in blocks. Matches `eld-chain` local-dev `blocks_per_epoch`
/// and cluster genesis. Summary live-range math uses this so at least two
/// epochs stay above `end_height`. Genesis/protocol config can replace the
/// app-side value later; keep this in sync with local-dev until then.
pub const BLOCKS_PER_EPOCH: i64 = 20;
