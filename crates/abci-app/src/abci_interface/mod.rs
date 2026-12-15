//! ABCI-facing connection pieces ported from `eld-chain` `node_app`.
//!
//! Slice so far: [`chain_tip`], [`snapshot`], [`info`], [`mempool`], [`content`], and [`consensus`].

pub mod chain_tip;
pub mod consensus;
pub mod content;
pub mod info;
pub mod mempool;
pub mod snapshot;

pub use consensus::{ConsensusConnection, ConsensusConnectionNewContext};
