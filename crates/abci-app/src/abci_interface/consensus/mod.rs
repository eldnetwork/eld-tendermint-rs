//! ABCI `Consensus` connection: deliver-tx dispatch, transaction processors, and state machine hooks.
//!
//! `expect` / `unwrap` match the former `eld-node` consensus code (fatal on poison / invariant).
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod abci;
mod begin_block;
mod challenges;
mod commit;
mod connection;
mod deliver_tx;
mod end_block;
mod epoch;
mod init_chain;
mod rewards;

pub mod tx_deliver;
pub mod tx_processor;

pub use connection::{ConsensusConnection, ConsensusConnectionNewContext};
pub use end_block::second_to_last_epoch_height;
pub use rewards::ValidatorRewardManager;

#[cfg(test)]
mod tests;
