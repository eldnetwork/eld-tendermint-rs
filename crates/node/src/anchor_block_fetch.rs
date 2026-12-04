//! Fetch the summary end-height block and its commit over JSON-RPC.
//!
//! Separate from summary fetch: call this after a verified summary is in hand.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use eld_tendermint_types::{Block, BlockId, Commit, Level, SummaryHeader, log_line};
use serde_json::Value;

use crate::error::Error;
use crate::rpc_json::{RpcBlockResult, RpcCommitResult};
use crate::summary_fetch::SummaryPeer;

const RPC_TIMEOUT: Duration = Duration::from_secs(10);

/// Block at the summary end height, plus the commit that seals it.
#[derive(Clone, Debug)]
pub(crate) struct AnchorBlock {
    pub block: Block,
    pub block_id: BlockId,
    pub seen_commit: Commit,
}

/// Loads `block` and `commit` at `header.end_height` from `peer`, then checks
/// they match the summary (`last_block_id`, height, commit).
///
/// Does not compare `block.header.app_hash` to `header.app_hash`: those are
/// `Commit(H-1)` and `Commit(H)`.
///
/// # Errors
///
/// Returns an error when RPC, parse, or verification fails.
pub(crate) fn fetch_anchor_block(
    peer: &SummaryPeer,
    header: &SummaryHeader,
) -> Result<AnchorBlock, Error> {
    let height = header.end_height;
    let height_text = height.to_string();
    log_line(
        Level::Info,
        "main",
        "Fetching summary end-height block",
        &[("peer", peer.id.as_str()), ("height", height_text.as_str())],
    );
    let block_request =
        format!(r#"{{"jsonrpc":"2.0","method":"block","id":1,"params":{{"height":"{height}"}}}}"#);
    let rpc_addr = format!("{}:{}", peer.rpc_host, peer.rpc_port);
    let block_response = rpc_call(&rpc_addr, &block_request, RPC_TIMEOUT)
        .map_err(|err| Error::new(format!("restore block fetch failed: {err}")))?;
    let (block, block_id) = parse_block_rpc(&block_response)
        .map_err(|err| Error::new(format!("restore block fetch failed: {err}")))?;
    log_line(
        Level::Info,
        "main",
        "Received summary end-height block",
        &[("height", height_text.as_str())],
    );

    log_line(
        Level::Info,
        "main",
        "Fetching summary end-height commit",
        &[("height", height_text.as_str())],
    );
    let commit_request =
        format!(r#"{{"jsonrpc":"2.0","method":"commit","id":1,"params":{{"height":"{height}"}}}}"#);
    let commit_response = rpc_call(&rpc_addr, &commit_request, RPC_TIMEOUT)
        .map_err(|err| Error::new(format!("restore commit fetch failed: {err}")))?;
    let seen_commit = parse_commit_rpc(&commit_response)
        .map_err(|err| Error::new(format!("restore commit fetch failed: {err}")))?;
    log_line(
        Level::Info,
        "main",
        "Received summary end-height commit",
        &[("height", height_text.as_str())],
    );

    verify_anchor_against_summary(header, &block, &block_id, &seen_commit)
        .map_err(|err| Error::new(format!("restore block verify failed: {err}")))?;

    Ok(AnchorBlock {
        block,
        block_id,
        seen_commit,
    })
}

fn verify_anchor_against_summary(
    header: &SummaryHeader,
    block: &Block,
    block_id: &BlockId,
    seen_commit: &Commit,
) -> Result<(), String> {
    if block.header.height != header.end_height {
        return Err(format!(
            "anchor block height {} != summary end_height {}",
            block.header.height, header.end_height
        ));
    }
    if block_id != &header.last_block_id {
        return Err("anchor block_id does not match summary last_block_id".to_owned());
    }
    let Some(computed_hash) = block.hash() else {
        return Err(
            "anchor block hash missing (nil last_commit or empty validators_hash)".to_owned(),
        );
    };
    if computed_hash.as_bytes().as_slice() != block_id.hash.as_slice() {
        return Err("anchor block hash does not match block_id.hash".to_owned());
    }
    if seen_commit.height != header.end_height {
        return Err(format!(
            "anchor commit height {} != summary end_height {}",
            seen_commit.height, header.end_height
        ));
    }
    if &seen_commit.block_id != block_id {
        return Err("anchor commit block_id does not match block_id".to_owned());
    }
    Ok(())
}

fn parse_block_rpc(response: &str) -> Result<(Block, BlockId), String> {
    let json: Value =
        serde_json::from_str(response).map_err(|err| format!("malformed block JSON: {err}"))?;
    if let Some(err) = json.get("error").filter(|value| !value.is_null()) {
        return Err(format!("block RPC error: {err}"));
    }
    let result = json
        .get("result")
        .ok_or_else(|| "block response missing result".to_owned())?;
    if result.is_null() {
        return Err("block response has null result".to_owned());
    }
    let rpc: RpcBlockResult = serde_json::from_value(result.clone())
        .map_err(|err| format!("malformed block result: {err}"))?;
    rpc.into_block_and_id()
}

fn parse_commit_rpc(response: &str) -> Result<Commit, String> {
    let json: Value =
        serde_json::from_str(response).map_err(|err| format!("malformed commit JSON: {err}"))?;
    if let Some(err) = json.get("error").filter(|value| !value.is_null()) {
        return Err(format!("commit RPC error: {err}"));
    }
    let result = json
        .get("result")
        .ok_or_else(|| "commit response missing result".to_owned())?;
    if result.is_null() {
        return Err("commit response has null result".to_owned());
    }
    let rpc: RpcCommitResult = serde_json::from_value(result.clone())
        .map_err(|err| format!("malformed commit result: {err}"))?;
    rpc.into_commit()
}

fn rpc_call(addr: &str, body: &str, timeout: Duration) -> Result<String, String> {
    let mut stream =
        TcpStream::connect(addr).map_err(|err| format!("RPC connect {addr}: {err}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("RPC set timeout: {err}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("RPC set timeout: {err}"))?;
    let req = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|err| format!("RPC write: {err}"))?;
    let mut buf = Vec::new();
    stream
        .read_to_end(&mut buf)
        .map_err(|err| format!("RPC read: {err}"))?;
    let text = String::from_utf8(buf).map_err(|err| format!("RPC utf8: {err}"))?;
    let Some((_, response_body)) = text.split_once("\r\n\r\n") else {
        return Err("RPC response missing body".to_owned());
    };
    let status_line = text.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") && !status_line.ends_with(" 200") {
        return Err(format!("RPC HTTP status not ok: {status_line}"));
    }
    Ok(response_body.to_owned())
}
