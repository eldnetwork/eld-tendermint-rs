//! Transaction indexer (wire types + Tendermint RPC sync/prune workers).
//!
//! Ported from `eld-chain` `node_app` indexer. Sync and prune run on dedicated
//! OS threads with their own current-thread Tokio runtimes so they never enter
//! the ABCI DeliverTx / Commit path.

pub mod prune;
pub mod sync;
pub mod transaction_indexer;

pub use transaction_indexer::TransactionIndexer;

use eld_app_common::tx::Tx;
use serde::{Deserialize, Serialize};

/// Transaction status for indexed transactions
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum TransactionStatus {
    Success,
    Failed,
}

/// Indexed event structure for storage in database
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct IndexedEvent {
    pub tx_id: String,
    pub event_index: u32,
    pub event_type: String,
    pub attributes: Vec<(String, String)>,
    pub block_height: u64,
    pub block_index: u32,
    pub timestamp: u64,
}

/// Indexed transaction structure
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct IndexedTransaction {
    pub id: String,
    pub block_height: u64,
    pub block_index: u32,
    pub timestamp: u64,
    pub tx: Tx,
    pub status: TransactionStatus,
    pub gas_used: Option<u64>,
    pub events: Vec<IndexedEvent>,
}
