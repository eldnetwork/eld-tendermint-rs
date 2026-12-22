//! ABCI-facing connection pieces ported from `eld-chain` `node_app`.
//!
//! Slice so far: [`chain_tip`], [`snapshot`], [`info`], [`mempool`], [`content`], and [`consensus`].
//! [`build_abci_connections`] wires those connections without listening.

mod init;

pub mod chain_tip;
pub mod consensus;
pub mod content;
pub mod info;
pub mod mempool;
pub mod snapshot;

pub use consensus::{ConsensusConnection, ConsensusConnectionNewContext};
pub use init::{AbciConnections, AbciConnectionsContext, build_abci_connections};

#[cfg(test)]
mod tests;
