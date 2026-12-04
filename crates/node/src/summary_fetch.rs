//! Peer selection and summary fetch for Restore over JSON-RPC only.
//!
//! Peers come from `persistent_peers` and `addrbook.json`. Persistent peers and
//! peers that complete the secret handshake are tried first. Header and body
//! are loaded over `summary` and `summary_body` on each peer's RPC port (same
//! port number as this node's `rpc.laddr`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use base64::Engine;
use eld_tendermint_config::Config;
use eld_tendermint_p2p::{AddrBook, NodeKey, make_secret_connection};
use eld_tendermint_types::{Level, SummaryBody, SummaryHeader, log_line};
use serde_json::Value;

use crate::error::Error;
use crate::rpc_json::RpcSummaryHeader;

const RPC_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_RPC_TIMEOUT: Duration = Duration::from_secs(120);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);

/// Where a restore peer came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerSource {
    Persistent,
    AddrBookGood,
    AddrBookNew,
}

/// One peer that may serve a summary over RPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SummaryPeer {
    pub id: String,
    /// Host for P2P dial (hostname or IP).
    pub p2p_host: String,
    pub p2p_port: u16,
    /// Host for RPC dial. Same host as P2P for persistent peers and addrbook entries.
    pub rpc_host: String,
    pub rpc_port: u16,
    pub source: PeerSource,
    /// Set after a secret-handshake probe.
    pub handshake_ok: bool,
}

impl SummaryPeer {
    fn rpc_addr(&self) -> String {
        format!("{}:{}", self.rpc_host, self.rpc_port)
    }

    fn p2p_addr(&self) -> String {
        format!("{}:{}", self.p2p_host, self.p2p_port)
    }

    fn rank_key(&self) -> (u8, u8) {
        let source = match self.source {
            PeerSource::Persistent => 0,
            PeerSource::AddrBookGood => 1,
            PeerSource::AddrBookNew => 2,
        };
        let handshake = if self.handshake_ok { 0 } else { 1 };
        (source, handshake)
    }
}

/// Peer list for restore summary RPC. Lives on [`Config`] so collection stays with
/// the persistent-peers string and addrbook the config already names.
pub(crate) trait GetSummaryPeers {
    /// Persistent peers first, then addrbook (good before new). Skips `self_id`.
    ///
    /// `rpc_port` is this node's `rpc.laddr` port, used on every peer host.
    fn get_peers(
        &self,
        rpc_port: u16,
        book: &AddrBook,
        self_id: &str,
    ) -> Result<Vec<SummaryPeer>, Error>;
}

impl GetSummaryPeers for Config {
    fn get_peers(
        &self,
        rpc_port: u16,
        book: &AddrBook,
        self_id: &str,
    ) -> Result<Vec<SummaryPeer>, Error> {
        let mut peers = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for entry in self.p2p.persistent_peers.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let (id, host, p2p_port) = parse_peer_entry(entry)?;
            if id == self_id || !seen.insert(id.clone()) {
                continue;
            }
            peers.push(SummaryPeer {
                id,
                p2p_host: host.clone(),
                p2p_port,
                rpc_host: host,
                rpc_port,
                source: PeerSource::Persistent,
                handshake_ok: false,
            });
        }

        let mut book_peers = Vec::new();
        for addr in book.addresses() {
            if addr.id == self_id || seen.contains(&addr.id) {
                continue;
            }
            let Some(known) = book.get(&addr.id) else {
                continue;
            };
            seen.insert(addr.id.clone());
            let source = if known.is_good() {
                PeerSource::AddrBookGood
            } else {
                PeerSource::AddrBookNew
            };
            let host = addr.ip.to_string();
            book_peers.push(SummaryPeer {
                id: addr.id,
                p2p_host: host.clone(),
                p2p_port: addr.port,
                rpc_host: host,
                rpc_port,
                source,
                handshake_ok: false,
            });
        }
        book_peers.sort_by_key(|peer| match peer.source {
            PeerSource::AddrBookGood => 0,
            PeerSource::AddrBookNew => 1,
            PeerSource::Persistent => 2,
        });
        peers.extend(book_peers);
        Ok(peers)
    }
}

/// Opens the addrbook, reads this node's RPC port, then [`GetSummaryPeers::get_peers`].
pub(crate) fn collect_summary_peers(
    config: &Config,
    self_id: &str,
) -> Result<Vec<SummaryPeer>, Error> {
    log_line(Level::Info, "main", "Collecting peers", &[]);
    let rpc_port = rpc_listen_port(&config.rpc.laddr)?;
    let book = AddrBook::open(config.p2p.addr_book_file());
    config.get_peers(rpc_port, &book, self_id)
}

/// Probes each peer's P2P port. Peers that complete the handshake are sorted first
/// within their source group.
pub(crate) fn probe_secret_handshakes(peers: &mut [SummaryPeer], node_key: &NodeKey) {
    log_line(Level::Info, "main", "Probing handshakes", &[]);
    for peer in peers.iter_mut() {
        peer.handshake_ok = try_secret_handshake(peer, node_key);
        if peer.handshake_ok {
            log_line(
                Level::Info,
                "main",
                "restore peer handshake ok",
                &[("peer", peer.id.as_str()), ("addr", &peer.p2p_addr())],
            );
        }
    }
    peers.sort_by_key(SummaryPeer::rank_key);
}

/// Tries each peer until header and body both verify. Body failures move on to
/// the next peer (header is re-fetched there).
pub(crate) fn fetch_summary(
    peers: &[SummaryPeer],
    chain_id: &str,
) -> Result<(SummaryHeader, SummaryBody, SummaryPeer), Error> {
    if peers.is_empty() {
        return Err(Error::new(
            "restore summary fetch failed: no peers in persistent_peers or addrbook",
        ));
    }
    let mut last_err = String::from("no peer attempted");
    for peer in peers {
        let rpc = peer.rpc_addr();
        log_line(
            Level::Info,
            "main",
            "restore summary fetch try",
            &[
                ("peer", peer.id.as_str()),
                ("rpc", rpc.as_str()),
                (
                    "source",
                    match peer.source {
                        PeerSource::Persistent => "persistent",
                        PeerSource::AddrBookGood => "addrbook-good",
                        PeerSource::AddrBookNew => "addrbook-new",
                    },
                ),
            ],
        );
        match fetch_summary_from_peer(peer, chain_id) {
            Ok((header, body)) => {
                log_line(
                    Level::Info,
                    "main",
                    "restore summary received",
                    &[
                        ("peer", peer.id.as_str()),
                        ("end_height", &header.end_height.to_string()),
                        ("body_bytes", &body.state_snapshot.len().to_string()),
                    ],
                );
                return Ok((header, body, peer.clone()));
            }
            Err(err) => {
                last_err = err;
                log_line(
                    Level::Info,
                    "main",
                    "restore summary fetch peer failed",
                    &[("peer", peer.id.as_str()), ("err", last_err.as_str())],
                );
            }
        }
    }
    Err(Error::new(format!(
        "restore summary fetch failed: no usable summary from any peer ({last_err})"
    )))
}

fn fetch_summary_from_peer(
    peer: &SummaryPeer,
    chain_id: &str,
) -> Result<(SummaryHeader, SummaryBody), String> {
    let network = rpc_status_network(&peer.rpc_addr())?;
    if network != chain_id {
        return Err(format!(
            "chain id mismatch: peer network {network:?}, local {chain_id:?}"
        ));
    }
    log_line(
        Level::Info,
        "main",
        "Sending request to fetch summary header",
        &[],
    );
    let header_response = rpc_call(
        &peer.rpc_addr(),
        r#"{"jsonrpc":"2.0","method":"summary","id":1,"params":{}}"#,
        RPC_TIMEOUT,
    )?;
    let header = parse_summary_rpc(&header_response)?;
    log_line(
        Level::Info,
        "main",
        "Received summary header from peer",
        &[],
    );
    log_line(
        Level::Info,
        "main",
        "Sending request to fetch summary body",
        &[],
    );
    let body_response = rpc_call(
        &peer.rpc_addr(),
        r#"{"jsonrpc":"2.0","method":"summary_body","id":1,"params":{}}"#,
        BODY_RPC_TIMEOUT,
    )?;
    let body = parse_summary_body_rpc(&body_response)?;
    log_line(Level::Info, "main", "Received summary body from peer", &[]);
    if body.hash() != header.body_hash {
        return Err("summary body hash mismatch".to_owned());
    }
    Ok((header, body))
}

fn parse_summary_rpc(response: &str) -> Result<SummaryHeader, String> {
    let json: Value =
        serde_json::from_str(response).map_err(|err| format!("malformed summary JSON: {err}"))?;
    if let Some(err) = json.get("error").filter(|value| !value.is_null()) {
        let data = err.get("data").and_then(Value::as_str).unwrap_or("");
        if data == "summary not found" {
            return Err("summary not found".to_owned());
        }
        return Err(format!("summary RPC error: {err}"));
    }
    let result = json
        .get("result")
        .ok_or_else(|| "summary response missing result".to_owned())?;
    if result.is_null() {
        return Err("summary response has null result".to_owned());
    }
    let rpc: RpcSummaryHeader = serde_json::from_value(result.clone())
        .map_err(|err| format!("malformed summary header: {err}"))?;
    rpc.into_summary_header()
}

fn parse_summary_body_rpc(response: &str) -> Result<SummaryBody, String> {
    let json: Value = serde_json::from_str(response)
        .map_err(|err| format!("malformed summary_body JSON: {err}"))?;
    if let Some(err) = json.get("error").filter(|value| !value.is_null()) {
        let data = err.get("data").and_then(Value::as_str).unwrap_or("");
        if data == "summary body not found" {
            return Err("summary body not found".to_owned());
        }
        return Err(format!("summary_body RPC error: {err}"));
    }
    let result = json
        .get("result")
        .ok_or_else(|| "summary_body response missing result".to_owned())?;
    let encoded = result
        .get("state_snapshot")
        .and_then(Value::as_str)
        .ok_or_else(|| "summary_body response missing state_snapshot".to_owned())?;
    let state_snapshot = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| format!("summary_body state_snapshot base64: {err}"))?;
    Ok(SummaryBody { state_snapshot })
}

fn rpc_status_network(rpc_addr: &str) -> Result<String, String> {
    let body = rpc_call(
        rpc_addr,
        r#"{"jsonrpc":"2.0","method":"status","id":1,"params":{}}"#,
        RPC_TIMEOUT,
    )?;
    let json: Value =
        serde_json::from_str(&body).map_err(|err| format!("malformed status JSON: {err}"))?;
    if let Some(err) = json.get("error").filter(|value| !value.is_null()) {
        return Err(format!("status RPC error: {err}"));
    }
    json.pointer("/result/node_info/network")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "status response missing node_info.network".to_owned())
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

fn try_secret_handshake(peer: &SummaryPeer, node_key: &NodeKey) -> bool {
    let Ok(mut stream) = TcpStream::connect(peer.p2p_addr()) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
    make_secret_connection(&mut stream, &node_key.priv_key).is_ok()
}

fn parse_peer_entry(entry: &str) -> Result<(String, String, u16), Error> {
    let raw = entry.trim().strip_prefix("tcp://").unwrap_or(entry.trim());
    let Some((id, hostport)) = raw.split_once('@') else {
        return Err(Error::new(format!("invalid persistent peer: {entry}")));
    };
    if id.len() != 40 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::new(format!("invalid persistent peer id: {entry}")));
    }
    let (host, port_text) = split_host_port(hostport)
        .ok_or_else(|| Error::new(format!("invalid persistent peer hostport: {entry}")))?;
    let port: u16 = port_text
        .parse()
        .map_err(|_| Error::new(format!("invalid persistent peer port: {entry}")))?;
    if host.is_empty() {
        return Err(Error::new(format!("invalid persistent peer host: {entry}")));
    }
    Ok((id.to_ascii_lowercase(), host.to_owned(), port))
}

fn split_host_port(hostport: &str) -> Option<(&str, &str)> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        return Some((host, port));
    }
    hostport.rsplit_once(':')
}

fn rpc_listen_port(laddr: &str) -> Result<u16, Error> {
    let raw = laddr
        .strip_prefix("tcp://")
        .ok_or_else(|| Error::new(format!("rpc.laddr must start with tcp://: {laddr}")))?;
    let port_text = split_host_port(raw)
        .map(|(_, port)| port)
        .ok_or_else(|| Error::new(format!("rpc.laddr missing port: {laddr}")))?;
    port_text
        .parse()
        .map_err(|_| Error::new(format!("rpc.laddr bad port: {laddr}")))
}

/// Fetches a verified summary header and body using peers from `config`.
///
/// Also returns the peer that supplied them so restore can fetch the end-height
/// block from the same host.
pub(crate) fn fetch_verified_summary(
    config: &Config,
    self_id: &str,
    node_key: &NodeKey,
    chain_id: &str,
) -> Result<(SummaryHeader, SummaryBody, SummaryPeer), Error> {
    log_line(Level::Info, "main", "Fetching verified summary", &[]);
    let mut peers = collect_summary_peers(config, self_id)?;
    probe_secret_handshakes(&mut peers, node_key);
    fetch_summary(&peers, chain_id)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use eld_tendermint_crypto::{PrivKey, sum};
    use eld_tendermint_types::{
        ConsensusParams, Hash, PartSetHeader, SummaryHeader, SummaryInput, Validator, ValidatorSet,
    };

    use super::*;

    fn sample_header() -> SummaryHeader {
        let key = PrivKey::generate();
        let pub_key = key.public_key().unwrap();
        let validator = Validator::new(pub_key, 10);
        let validators = ValidatorSet::new(vec![validator]).unwrap();
        let body = b"snapshot-bytes";
        SummaryHeader::build(
            SummaryInput {
                end_height: 10,
                last_block_id: eld_tendermint_types::BlockId {
                    hash: sum(b"block").to_vec(),
                    part_set_header: PartSetHeader {
                        total: 1,
                        hash: sum(b"parts").to_vec(),
                    },
                },
                last_results_hash: Hash::from_array(sum(b"results")),
                app_hash: Hash::from_array(sum(b"app")),
                last_height_validators_changed: 1,
                last_height_consensus_params_changed: 1,
                validators: validators.copy(),
                next_validators: validators,
                consensus_params: ConsensusParams::default_params(),
            },
            body,
        )
        .unwrap()
    }

    #[test]
    fn parse_peer_entry_keeps_hostname() {
        let (id, host, port) =
            parse_peer_entry("9ab26a12cbdbebbfaa962841ae782a5459b4d704@tendermint-1:26656")
                .unwrap();
        assert_eq!(id, "9ab26a12cbdbebbfaa962841ae782a5459b4d704");
        assert_eq!(host, "tendermint-1");
        assert_eq!(port, 26656);
    }

    #[test]
    fn collect_prefers_persistent_then_addrbook_good() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("eld-tm-summary-peers-{nanos}"));
        fs::create_dir_all(home.join("config")).unwrap();
        let addrbook = home.join("config/addrbook.json");
        let mut book = AddrBook::open(&addrbook);
        let good = eld_tendermint_p2p::NetAddress::parse(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa@127.0.0.1:26666",
        )
        .unwrap();
        let new_peer = eld_tendermint_p2p::NetAddress::parse(
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb@127.0.0.1:26676",
        )
        .unwrap();
        let src = good.clone();
        book.add(good.clone(), src.clone());
        book.add(new_peer.clone(), src);
        book.mark_good(&good.id);
        book.save().unwrap();

        let mut config = Config::default_config();
        config.set_root(&home);
        config.rpc.laddr = "tcp://0.0.0.0:26657".to_owned();
        config.p2p.persistent_peers =
            "9ab26a12cbdbebbfaa962841ae782a5459b4d704@tendermint-1:26656".to_owned();

        let peers =
            collect_summary_peers(&config, "ffffffffffffffffffffffffffffffffffffffff").unwrap();
        assert_eq!(peers.len(), 3);
        assert_eq!(peers[0].source, PeerSource::Persistent);
        assert_eq!(peers[0].rpc_host, "tendermint-1");
        assert_eq!(peers[0].rpc_port, 26657);
        assert_eq!(peers[1].id, good.id);
        assert_eq!(peers[1].source, PeerSource::AddrBookGood);
        assert_eq!(peers[1].rpc_port, 26657);
        assert_eq!(peers[2].id, new_peer.id);
        assert_eq!(peers[2].source, PeerSource::AddrBookNew);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn round_trip_summary_rpc_json_checks_out() {
        let header = sample_header();
        let rpc = RpcSummaryHeader::from_summary_header(&header);
        let value = serde_json::to_value(&rpc).unwrap();
        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": value,
        })
        .to_string();
        let parsed = parse_summary_rpc(&body).unwrap();
        assert_eq!(parsed, header);
    }

    #[test]
    fn summary_not_found_is_peer_failure() {
        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"Internal error","data":"summary not found"}}"#;
        let err = parse_summary_rpc(body).unwrap_err();
        assert_eq!(err, "summary not found");
    }

    #[test]
    fn parse_summary_body_checks_hash_against_header() {
        let header = sample_header();
        let snapshot = b"snapshot-bytes".to_vec();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&snapshot);
        let response = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "state_snapshot": encoded },
        })
        .to_string();
        let body = parse_summary_body_rpc(&response).unwrap();
        assert_eq!(body.state_snapshot, snapshot);
        assert_eq!(body.hash(), header.body_hash);

        let bad = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "state_snapshot": base64::engine::general_purpose::STANDARD.encode(b"other")
            },
        })
        .to_string();
        let other = parse_summary_body_rpc(&bad).unwrap();
        assert_ne!(other.hash(), header.body_hash);
    }

    #[test]
    fn summary_body_not_found_is_peer_failure() {
        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"Internal error","data":"summary body not found"}}"#;
        let err = parse_summary_body_rpc(body).unwrap_err();
        assert_eq!(err, "summary body not found");
    }

    #[test]
    fn handshake_rank_sorts_persistent_ok_first() {
        let mut peers = vec![
            SummaryPeer {
                id: "a".into(),
                p2p_host: "h".into(),
                p2p_port: 1,
                rpc_host: "h".into(),
                rpc_port: 2,
                source: PeerSource::AddrBookGood,
                handshake_ok: true,
            },
            SummaryPeer {
                id: "b".into(),
                p2p_host: "h".into(),
                p2p_port: 1,
                rpc_host: "h".into(),
                rpc_port: 2,
                source: PeerSource::Persistent,
                handshake_ok: false,
            },
            SummaryPeer {
                id: "c".into(),
                p2p_host: "h".into(),
                p2p_port: 1,
                rpc_host: "h".into(),
                rpc_port: 2,
                source: PeerSource::Persistent,
                handshake_ok: true,
            },
        ];
        peers.sort_by_key(SummaryPeer::rank_key);
        assert_eq!(peers[0].id, "c");
        assert_eq!(peers[1].id, "b");
        assert_eq!(peers[2].id, "a");
    }
}
