//! ABCI-facing connection pieces ported from `eld-chain` `node_app`.
//!
//! Slice so far: [`chain_tip`], [`snapshot`], and [`info`].

pub mod chain_tip;
pub mod info;
pub mod snapshot;
