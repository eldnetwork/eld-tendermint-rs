//! ABCI-facing connection pieces ported from `eld-chain` `node_app`.
//!
//! Slice so far: [`chain_tip`], [`snapshot`], [`info`], and [`mempool`].

pub mod chain_tip;
pub mod info;
pub mod mempool;
pub mod snapshot;
