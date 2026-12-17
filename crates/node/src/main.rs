//! `eld-tendermint start` loads one home and serves REST and JSON-RPC.
//! `eld-tendermint unsafe-reset-all` wipes chain data for the next start.

mod anchor_block_fetch;
mod app;
mod boot_mode;
mod challenge_response;
mod connection;
mod content_wait;
mod disc_data;
mod error;
mod local_app;
mod local_start;
mod log;
mod node;
mod reset;
mod rest;
mod restore;
mod rpc;
mod rpc_json;
mod summary_fetch;
mod wait;
mod ws;

fn main() {
    if let Err(err) = node::run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
