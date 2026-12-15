//! Tendermint content-channel JSON-RPC helpers used from consensus commit / end_block.
//!
//! Ported from `eld-chain` `node_app` `api/content_channel` (same behavior).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use eld_app_common::NodeId;
use eld_tendermint_proto::content::CapacityChallenge;
use serde_json::Value;
use tracing::{info, warn};

use crate::abci_interface::content::blob_matches_content_id;

const CONTENT_RPC_TIMEOUT: Duration = Duration::from_secs(5);
const CONTENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONTENT_CHALLENGE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PEERS: usize = 3;

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

type ChannelRpcError = String;

pub fn tendermint_rpc_url() -> String {
    std::env::var("TENDERMINT_RPC_URL").unwrap_or_else(|_| "http://127.0.0.1:26657".to_string())
}

/// Connected peer whose id is this provider's registered Tendermint node id.
pub fn peer_id_for_node(peers: &[String], node_id: &NodeId) -> Option<String> {
    let id = node_id.to_hex();
    peers
        .iter()
        .find(|peer_id| peer_id.eq_ignore_ascii_case(&id))
        .cloned()
}

/// Queue each challenge to the peer registered for that provider and wait for its proof.
/// Call this off the consensus task. A provider with no connected peer is skipped.
pub async fn send_challenges(challenges: &[CapacityChallenge]) {
    if challenges.is_empty() {
        return;
    }
    let url = tendermint_rpc_url();
    let Ok(peers) = connected_peers(&url).await else {
        warn!("capacity challenges were not sent; the node RPC is unreachable");
        return;
    };
    for challenge in challenges {
        let Ok(node_id) = NodeId::from_slice(&challenge.node_id) else {
            warn!(
                challenge_id = %challenge.challenge_id,
                "capacity challenge was not sent; its node id is not 20 bytes"
            );
            continue;
        };
        let Some(peer_id) = peer_id_for_node(&peers, &node_id) else {
            warn!(
                challenge_id = %challenge.challenge_id,
                node_id = %node_id,
                "capacity challenge was not sent; that provider is not a connected peer"
            );
            continue;
        };
        info!(
            challenge_id = %challenge.challenge_id,
            peer_id = %peer_id,
            "capacity challenge sent"
        );
        if send_challenge(&url, &peer_id, challenge).await.is_err() {
            warn!(
                challenge_id = %challenge.challenge_id,
                peer_id = %peer_id,
                "capacity challenge received no proof"
            );
        }
    }
}

/// Fetch each content key this commit did not already have. Runs off the consensus task.
pub async fn sync_content_keys(content_ids: Vec<String>) {
    for content_id in content_ids {
        match request_content_from_peers(&content_id).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                warn!(
                    content_id,
                    "pinboard content was not found on connected peers"
                );
            }
            Err(err) => {
                warn!(
                    content_id,
                    error = ?err,
                    "pinboard content sync failed"
                );
            }
        }
    }
}

/// Ask connected peers for `content_id` on the content channel.
pub async fn request_content_from_peers(content_id: &str) -> Result<Option<Vec<u8>>, String> {
    let url = tendermint_rpc_url();
    let Ok(peers) = connected_peers(&url).await else {
        return Ok(None);
    };
    for peer_id in peers.into_iter().take(MAX_PEERS) {
        let request_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        let Ok(blob) = request_one(&url, &peer_id, request_id, content_id).await else {
            continue;
        };
        if blob_matches_content_id(content_id, &blob) {
            info!(content_id, peer_id = %peer_id, "content synced");
            return Ok(Some(blob));
        }
    }
    Ok(None)
}

async fn send_challenge(
    url: &str,
    peer_id: &str,
    challenge: &CapacityChallenge,
) -> Result<(), ChannelRpcError> {
    let result = rpc_timeout(
        url,
        "content_challenge",
        serde_json::json!({
            "peer_id": peer_id,
            "challenge_id": challenge.challenge_id,
            "challenger": BASE64_STANDARD.encode(&challenge.challenger),
            "provider": BASE64_STANDARD.encode(&challenge.provider),
            "chunk_indices": challenge.chunk_indices,
            "block_height": challenge.block_height,
            "merkle_root": BASE64_STANDARD.encode(&challenge.merkle_root),
            "seed": BASE64_STANDARD.encode(&challenge.seed),
            "expiration_block": challenge.expiration_block,
            "timestamp": challenge.timestamp,
            "node_id": BASE64_STANDARD.encode(&challenge.node_id),
        }),
        CONTENT_CHALLENGE_TIMEOUT,
    )
    .await?;
    let returned = result
        .get("challenge_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if returned != challenge.challenge_id {
        return Err("content_challenge_reply: proof was for a different challenge".to_string());
    }
    Ok(())
}

async fn request_one(
    url: &str,
    peer_id: &str,
    request_id: u64,
    content_id: &str,
) -> Result<Vec<u8>, ChannelRpcError> {
    let result = rpc_timeout(
        url,
        "content_request",
        serde_json::json!({
            "peer_id": peer_id,
            "request_id": request_id,
            "content_id": content_id,
        }),
        CONTENT_REQUEST_TIMEOUT,
    )
    .await?;
    result
        .get("blob")
        .and_then(Value::as_str)
        .and_then(|text| BASE64_STANDARD.decode(text).ok())
        .ok_or_else(|| "content_request_blob: content response did not include a blob".to_string())
}

async fn connected_peers(url: &str) -> Result<Vec<String>, ChannelRpcError> {
    let result = rpc(url, "net_info", Value::Null).await?;
    let Some(peers) = result.get("peers").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(peers
        .iter()
        .filter_map(|peer| {
            peer.get("node_info")
                .and_then(|info| info.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect())
}

async fn rpc(url: &str, method: &str, params: Value) -> Result<Value, ChannelRpcError> {
    rpc_timeout(url, method, params, CONTENT_RPC_TIMEOUT).await
}

async fn rpc_timeout(
    url: &str,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, ChannelRpcError> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|err| format!("content_rpc_client: {err}"))?;
    let response = client
        .post(url)
        .json(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }))
        .send()
        .await
        .map_err(|err| format!("content_rpc_unreachable: {err}"))?;
    let body: Value = response
        .json()
        .await
        .map_err(|err| format!("content_rpc_response: {err}"))?;
    if let Some(error) = body.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("content rpc failed");
        return Err(format!("content_rpc_failed: {message}"));
    }
    body.get("result")
        .cloned()
        .ok_or_else(|| "content_rpc_result: Tendermint content RPC returned no result".to_string())
}
