//! ABCI-facing connection pieces ported from `eld-chain` `node_app`.
//!
//! Slice so far: [`chain_tip`] and [`snapshot`] (manager, codec, Snapshot connection).

pub mod chain_tip;
pub mod snapshot;
