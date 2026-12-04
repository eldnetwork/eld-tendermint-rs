//! RPC JSON.
//!
//! `status` follows Tendermint 0.34 JSON-RPC: protocol versions, heights, and
//! voting power are decimal strings. Hashes and addresses that are Go
//! `bytes.HexBytes` (block IDs, header hashes, proposer and validator
//! addresses, transaction hashes in `broadcast_tx_*`, `tx`, `tx_search`, and Tx
//! events) are uppercase hex. Other byte fields stay standard base64. Field
//! names are the Go `json` tags. Public keys stay the Amino envelope from
//! [`marshal_pub_key`](eld_tendermint_crypto::marshal_pub_key).

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use eld_tendermint_crypto::{PubKey, marshal_pub_key, unmarshal_pub_key};
use eld_tendermint_proto::types::BlockIdFlag;
use eld_tendermint_types::{
    Block, BlockId, BlockParams, ChainId, Commit, CommitSig, ConsensusParams, ConsensusVersion,
    Duration, EvidenceList, EvidenceParams, Hash, Header, PartSetHeader, SummaryHeader, Time, Tx,
    Txs, Validator, ValidatorParams, ValidatorSet, VersionParams,
};

/// Standard base64, padding kept. An empty slice is `""`.
#[must_use]
pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Uppercase hex. An empty slice is `""`, which Tendermint uses for a missing hash.
#[must_use]
pub(crate) fn hex_upper(bytes: &[u8]) -> String {
    hex::encode(bytes).to_ascii_uppercase()
}

pub(crate) fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

#[derive(Serialize)]
pub(crate) struct StatusResponse {
    pub node_info: NodeInfo,
    pub sync_info: SyncInfo,
    pub validator_info: ValidatorInfo,
}

#[derive(Serialize)]
pub(crate) struct NodeInfo {
    pub protocol_version: ProtocolVersion,
    pub id: String,
    pub listen_addr: String,
    pub network: String,
    pub version: String,
    pub channels: String,
    pub moniker: String,
    pub other: NodeInfoOther,
}

#[derive(Serialize)]
pub(crate) struct ProtocolVersion {
    pub p2p: String,
    pub block: String,
    pub app: String,
}

#[derive(Serialize)]
pub(crate) struct NodeInfoOther {
    pub tx_index: String,
    pub rpc_address: String,
}

#[derive(Serialize)]
pub(crate) struct SyncInfo {
    pub latest_block_hash: String,
    pub latest_app_hash: String,
    pub latest_block_height: String,
    pub latest_block_time: String,
    pub earliest_block_hash: String,
    pub earliest_app_hash: String,
    pub earliest_block_height: String,
    pub earliest_block_time: String,
    pub catching_up: bool,
}

#[derive(Serialize)]
pub(crate) struct ValidatorInfo {
    pub address: String,
    pub pub_key: Value,
    pub voting_power: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcValidator {
    pub address: String,
    pub pub_key: Option<Value>,
    pub voting_power: i64,
    pub proposer_priority: i64,
}

impl RpcValidator {
    pub(crate) fn from_validator(validator: &Validator) -> Self {
        Self {
            address: hex_upper(&validator.address),
            pub_key: validator.pub_key.as_ref().and_then(amino_pub_key),
            voting_power: validator.voting_power,
            proposer_priority: validator.proposer_priority,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcBlockId {
    pub hash: String,
    pub parts: RpcPartSetHeader,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcPartSetHeader {
    pub total: u32,
    pub hash: String,
}

impl RpcBlockId {
    pub(crate) fn from_block_id(block_id: &BlockId) -> Self {
        Self {
            hash: hex_upper(&block_id.hash),
            parts: RpcPartSetHeader {
                total: block_id.part_set_header.total,
                hash: hex_upper(&block_id.part_set_header.hash),
            },
        }
    }

    pub(crate) fn into_block_id(self) -> Result<BlockId, String> {
        Ok(BlockId {
            hash: parse_hash_bytes(&self.hash, "block_id.hash")?,
            part_set_header: PartSetHeader {
                total: self.parts.total,
                hash: parse_hash_bytes(&self.parts.hash, "block_id.parts.hash")?,
            },
        })
    }
}

/// Header fields. `height` stays a decimal string, matching the responses already served.
#[derive(Serialize, Deserialize)]
pub(crate) struct RpcHeader {
    pub version: RpcConsensusVersion,
    pub chain_id: String,
    pub height: String,
    pub time: String,
    pub last_block_id: RpcBlockId,
    pub last_commit_hash: String,
    pub data_hash: String,
    pub validators_hash: String,
    pub next_validators_hash: String,
    pub consensus_hash: String,
    pub app_hash: String,
    pub last_results_hash: String,
    pub evidence_hash: String,
    pub proposer_address: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcConsensusVersion {
    pub block: String,
    pub app: String,
}

impl RpcHeader {
    pub(crate) fn from_header(header: &Header) -> Self {
        Self {
            version: RpcConsensusVersion {
                block: header.version.block.to_string(),
                app: header.version.app.to_string(),
            },
            chain_id: header.chain_id.as_str().to_owned(),
            height: header.height.to_string(),
            time: header.time.to_rfc3339(),
            last_block_id: RpcBlockId::from_block_id(&header.last_block_id),
            last_commit_hash: hex_upper(&header.last_commit_hash),
            data_hash: hex_upper(&header.data_hash),
            validators_hash: hex_upper(&header.validators_hash),
            next_validators_hash: hex_upper(&header.next_validators_hash),
            consensus_hash: hex_upper(&header.consensus_hash),
            app_hash: hex_upper(&header.app_hash),
            last_results_hash: hex_upper(&header.last_results_hash),
            evidence_hash: hex_upper(&header.evidence_hash),
            proposer_address: hex_upper(&header.proposer_address),
        }
    }

    pub(crate) fn into_header(self) -> Result<Header, String> {
        Ok(Header {
            version: ConsensusVersion {
                block: parse_u64(&self.version.block, "header.version.block")?,
                app: parse_u64(&self.version.app, "header.version.app")?,
            },
            chain_id: ChainId::new(self.chain_id),
            height: parse_i64(&self.height, "header.height")?,
            time: Time::parse_rfc3339(&self.time).map_err(|err| format!("header.time: {err}"))?,
            last_block_id: self.last_block_id.into_block_id()?,
            last_commit_hash: parse_hash_bytes(&self.last_commit_hash, "header.last_commit_hash")?,
            data_hash: parse_hash_bytes(&self.data_hash, "header.data_hash")?,
            validators_hash: parse_hash_bytes(&self.validators_hash, "header.validators_hash")?,
            next_validators_hash: parse_hash_bytes(
                &self.next_validators_hash,
                "header.next_validators_hash",
            )?,
            consensus_hash: parse_hash_bytes(&self.consensus_hash, "header.consensus_hash")?,
            app_hash: parse_hash_bytes(&self.app_hash, "header.app_hash")?,
            last_results_hash: parse_hash_bytes(
                &self.last_results_hash,
                "header.last_results_hash",
            )?,
            evidence_hash: parse_hash_bytes(&self.evidence_hash, "header.evidence_hash")?,
            proposer_address: parse_hash_bytes(&self.proposer_address, "header.proposer_address")?,
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct RpcBlockResult {
    pub block_id: RpcBlockId,
    pub block: RpcBlockBody,
}

#[derive(Deserialize)]
pub(crate) struct RpcBlockBody {
    pub header: RpcHeader,
    pub data: RpcBlockData,
    #[serde(default)]
    pub evidence: RpcBlockEvidence,
    pub last_commit: Option<RpcCommit>,
}

#[derive(Deserialize, Default)]
pub(crate) struct RpcBlockData {
    #[serde(default)]
    pub txs: Vec<String>,
}

#[derive(Deserialize, Default)]
pub(crate) struct RpcBlockEvidence {
    #[serde(default)]
    pub evidence: Vec<Value>,
}

#[derive(Deserialize)]
pub(crate) struct RpcCommitResult {
    pub signed_header: RpcSignedHeader,
}

#[derive(Deserialize)]
pub(crate) struct RpcSignedHeader {
    pub commit: RpcCommit,
}

#[derive(Deserialize)]
pub(crate) struct RpcCommit {
    pub height: Value,
    pub round: Value,
    pub block_id: RpcBlockId,
    #[serde(default)]
    pub signatures: Vec<RpcCommitSig>,
}

#[derive(Deserialize)]
pub(crate) struct RpcCommitSig {
    pub block_id_flag: i32,
    #[serde(default)]
    pub validator_address: String,
    #[serde(default)]
    pub timestamp: String,
    pub signature: Option<String>,
}

impl RpcBlockResult {
    pub(crate) fn into_block_and_id(self) -> Result<(Block, BlockId), String> {
        if !self.block.evidence.evidence.is_empty() {
            return Err(
                "block RPC evidence is present but restore only accepts empty evidence lists"
                    .to_owned(),
            );
        }
        let header = self.block.header.into_header()?;
        let mut txs = Vec::with_capacity(self.block.data.txs.len());
        for (index, encoded) in self.block.data.txs.iter().enumerate() {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|err| format!("block.data.txs[{index}] base64: {err}"))?;
            txs.push(Tx::new(bytes));
        }
        let last_commit = self
            .block
            .last_commit
            .map(RpcCommit::into_commit)
            .transpose()?;
        let block = Block {
            header,
            data: Txs::new(txs),
            evidence: EvidenceList::default(),
            last_commit,
        };
        Ok((block, self.block_id.into_block_id()?))
    }
}

impl RpcCommitResult {
    pub(crate) fn into_commit(self) -> Result<Commit, String> {
        self.signed_header.commit.into_commit()
    }
}

impl RpcCommit {
    pub(crate) fn into_commit(self) -> Result<Commit, String> {
        Ok(Commit {
            height: parse_json_i64(&self.height, "commit.height")?,
            round: i32::try_from(parse_json_i64(&self.round, "commit.round")?)
                .map_err(|_| "commit.round does not fit i32".to_owned())?,
            block_id: self.block_id.into_block_id()?,
            signatures: self
                .signatures
                .into_iter()
                .enumerate()
                .map(|(index, sig)| sig.into_commit_sig(index))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

impl RpcCommitSig {
    fn into_commit_sig(self, index: usize) -> Result<CommitSig, String> {
        let block_id_flag = match self.block_id_flag {
            1 => BlockIdFlag::Absent,
            2 => BlockIdFlag::Commit,
            3 => BlockIdFlag::Nil,
            other => {
                return Err(format!(
                    "commit.signatures[{index}].block_id_flag: unknown {other}"
                ));
            }
        };
        let validator_address = if self.validator_address.is_empty() {
            Vec::new()
        } else {
            parse_hash_bytes(
                &self.validator_address,
                &format!("commit.signatures[{index}].validator_address"),
            )?
        };
        let timestamp = if self.timestamp.is_empty() {
            Time::GO_ZERO
        } else {
            Time::parse_rfc3339(&self.timestamp)
                .map_err(|err| format!("commit.signatures[{index}].timestamp: {err}"))?
        };
        let signature = match self.signature {
            None => Vec::new(),
            Some(text) if text.is_empty() => Vec::new(),
            Some(text) => base64::engine::general_purpose::STANDARD
                .decode(text)
                .map_err(|err| format!("commit.signatures[{index}].signature base64: {err}"))?,
        };
        Ok(CommitSig {
            block_id_flag,
            validator_address,
            timestamp,
            signature,
        })
    }
}

fn parse_json_i64(value: &Value, field: &str) -> Result<i64, String> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .ok_or_else(|| format!("{field}: number does not fit i64")),
        Value::String(text) => parse_i64(text, field),
        _ => Err(format!("{field}: expected string or number")),
    }
}

/// Summary header. Heights are decimal strings. Hashes are uppercase hex.
#[derive(Serialize, Deserialize)]
pub(crate) struct RpcSummaryHeader {
    pub end_height: String,
    pub summary_hash: String,
    pub last_block_id: RpcBlockId,
    pub last_results_hash: String,
    pub app_hash: String,
    pub body_hash: String,
    pub validators_hash: String,
    pub next_validators_hash: String,
    pub consensus_hash: String,
    pub last_height_validators_changed: String,
    pub last_height_consensus_params_changed: String,
    pub validators: RpcValidatorSet,
    pub next_validators: RpcValidatorSet,
    pub consensus_params: RpcConsensusParams,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcValidatorSet {
    pub validators: Vec<RpcValidator>,
    pub proposer: Option<RpcValidator>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcConsensusParams {
    pub block: RpcBlockParams,
    pub evidence: RpcEvidenceParams,
    pub validator: RpcValidatorParams,
    pub version: RpcVersionParams,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcBlockParams {
    pub max_bytes: String,
    pub max_gas: String,
    pub time_iota_ms: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcEvidenceParams {
    pub max_age_num_blocks: String,
    pub max_age_duration: String,
    pub max_bytes: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcValidatorParams {
    pub pub_key_types: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RpcVersionParams {
    pub app_version: String,
}

impl RpcSummaryHeader {
    pub(crate) fn from_summary_header(header: &SummaryHeader) -> Self {
        Self {
            end_height: header.end_height.to_string(),
            summary_hash: hex_upper(header.summary_hash.as_bytes()),
            last_block_id: RpcBlockId::from_block_id(&header.last_block_id),
            last_results_hash: hex_upper(header.last_results_hash.as_bytes()),
            app_hash: hex_upper(header.app_hash.as_bytes()),
            body_hash: hex_upper(header.body_hash.as_bytes()),
            validators_hash: hex_upper(header.validators_hash.as_bytes()),
            next_validators_hash: hex_upper(header.next_validators_hash.as_bytes()),
            consensus_hash: hex_upper(header.consensus_hash.as_bytes()),
            last_height_validators_changed: header.last_height_validators_changed.to_string(),
            last_height_consensus_params_changed: header
                .last_height_consensus_params_changed
                .to_string(),
            validators: RpcValidatorSet::from_set(&header.validators),
            next_validators: RpcValidatorSet::from_set(&header.next_validators),
            consensus_params: RpcConsensusParams::from_params(&header.consensus_params),
        }
    }

    /// Builds a [`SummaryHeader`] and runs [`SummaryHeader::check`].
    pub(crate) fn into_summary_header(self) -> Result<SummaryHeader, String> {
        let header = SummaryHeader {
            end_height: parse_i64(&self.end_height, "end_height")?,
            summary_hash: parse_hash(&self.summary_hash, "summary_hash")?,
            last_block_id: self.last_block_id.into_block_id()?,
            last_results_hash: parse_hash(&self.last_results_hash, "last_results_hash")?,
            app_hash: parse_hash(&self.app_hash, "app_hash")?,
            body_hash: parse_hash(&self.body_hash, "body_hash")?,
            validators_hash: parse_hash(&self.validators_hash, "validators_hash")?,
            next_validators_hash: parse_hash(&self.next_validators_hash, "next_validators_hash")?,
            consensus_hash: parse_hash(&self.consensus_hash, "consensus_hash")?,
            last_height_validators_changed: parse_i64(
                &self.last_height_validators_changed,
                "last_height_validators_changed",
            )?,
            last_height_consensus_params_changed: parse_i64(
                &self.last_height_consensus_params_changed,
                "last_height_consensus_params_changed",
            )?,
            validators: self.validators.into_set("validators")?,
            next_validators: self.next_validators.into_set("next_validators")?,
            consensus_params: self.consensus_params.into_params()?,
        };
        header.check().map_err(|err| err.to_string())?;
        Ok(header)
    }
}

impl RpcValidatorSet {
    fn from_set(set: &ValidatorSet) -> Self {
        Self {
            validators: set
                .validators()
                .iter()
                .map(RpcValidator::from_validator)
                .collect(),
            proposer: set.proposer().map(RpcValidator::from_validator),
        }
    }

    fn into_set(self, field: &str) -> Result<ValidatorSet, String> {
        if self.validators.is_empty() {
            return Err(format!("{field}: empty validator set"));
        }
        let mut validators = Vec::with_capacity(self.validators.len());
        for validator in self.validators {
            validators.push(validator.into_proto_validator(field)?);
        }
        let Some(proposer) = self.proposer else {
            return Err(format!("{field}: missing proposer"));
        };
        let proposer = proposer.into_proto_validator(field)?;
        let proto = eld_tendermint_proto::types::ValidatorSet {
            validators,
            proposer: Some(proposer),
            total_voting_power: 0,
        };
        ValidatorSet::try_from_proto(&proto).map_err(|err| format!("{field}: {err}"))
    }
}

impl RpcValidator {
    fn into_proto_validator(
        self,
        field: &str,
    ) -> Result<eld_tendermint_proto::types::Validator, String> {
        let address =
            hex::decode(&self.address).map_err(|err| format!("{field}.address: {err}"))?;
        let pub_key = match self.pub_key {
            Some(value) => {
                let encoded = serde_json::to_string(&value)
                    .map_err(|err| format!("{field}.pub_key: {err}"))?;
                let key =
                    unmarshal_pub_key(&encoded).map_err(|err| format!("{field}.pub_key: {err}"))?;
                Some(eld_tendermint_crypto::pub_key_to_proto(&key))
            }
            None => None,
        };
        Ok(eld_tendermint_proto::types::Validator {
            address,
            pub_key,
            voting_power: self.voting_power,
            proposer_priority: self.proposer_priority,
        })
    }
}

impl RpcConsensusParams {
    fn from_params(params: &ConsensusParams) -> Self {
        Self {
            block: RpcBlockParams {
                max_bytes: params.block.max_bytes.to_string(),
                max_gas: params.block.max_gas.to_string(),
                time_iota_ms: params.block.time_iota_ms.to_string(),
            },
            evidence: RpcEvidenceParams {
                max_age_num_blocks: params.evidence.max_age_num_blocks.to_string(),
                max_age_duration: params.evidence.max_age_duration.total_nanos().to_string(),
                max_bytes: params.evidence.max_bytes.to_string(),
            },
            validator: RpcValidatorParams {
                pub_key_types: params.validator.pub_key_types.clone(),
            },
            version: RpcVersionParams {
                app_version: params.version.app_version.to_string(),
            },
        }
    }

    fn into_params(self) -> Result<ConsensusParams, String> {
        let max_age_nanos = parse_i128(&self.evidence.max_age_duration, "max_age_duration")?;
        Ok(ConsensusParams {
            block: BlockParams {
                max_bytes: parse_i64(&self.block.max_bytes, "block.max_bytes")?,
                max_gas: parse_i64(&self.block.max_gas, "block.max_gas")?,
                time_iota_ms: parse_i64(&self.block.time_iota_ms, "block.time_iota_ms")?,
            },
            evidence: EvidenceParams {
                max_age_num_blocks: parse_i64(
                    &self.evidence.max_age_num_blocks,
                    "evidence.max_age_num_blocks",
                )?,
                max_age_duration: Duration::from_nanos(max_age_nanos)
                    .map_err(|err| format!("evidence.max_age_duration: {err}"))?,
                max_bytes: parse_i64(&self.evidence.max_bytes, "evidence.max_bytes")?,
            },
            validator: ValidatorParams {
                pub_key_types: self.validator.pub_key_types,
            },
            version: VersionParams {
                app_version: parse_u64(&self.version.app_version, "version.app_version")?,
            },
        })
    }
}

fn amino_pub_key(key: &PubKey) -> Option<Value> {
    serde_json::from_str(&marshal_pub_key(key)).ok()
}

fn parse_i64(text: &str, field: &str) -> Result<i64, String> {
    text.parse()
        .map_err(|err| format!("{field}: invalid i64 {text:?}: {err}"))
}

fn parse_i128(text: &str, field: &str) -> Result<i128, String> {
    text.parse()
        .map_err(|err| format!("{field}: invalid i128 {text:?}: {err}"))
}

fn parse_u64(text: &str, field: &str) -> Result<u64, String> {
    text.parse()
        .map_err(|err| format!("{field}: invalid u64 {text:?}: {err}"))
}

fn parse_hash(text: &str, field: &str) -> Result<Hash, String> {
    Hash::from_bytes(&parse_hash_bytes(text, field)?).map_err(|err| format!("{field}: {err}"))
}

fn parse_hash_bytes(text: &str, field: &str) -> Result<Vec<u8>, String> {
    hex::decode(text).map_err(|err| format!("{field}: {err}"))
}

#[cfg(test)]
mod tests {
    use eld_tendermint_crypto::{sum, unmarshal_pub_key};
    use eld_tendermint_types::{
        ConsensusParams, Hash, PartSetHeader, SummaryHeader, SummaryInput, Validator, ValidatorSet,
    };

    use super::*;

    #[test]
    fn summary_header_rpc_round_trip_checks() {
        let header = sample_summary_header();
        let rpc = RpcSummaryHeader::from_summary_header(&header);
        let again = serde_json::from_value::<RpcSummaryHeader>(to_json(&rpc))
            .unwrap()
            .into_summary_header()
            .unwrap();
        assert_eq!(again, header);
    }

    #[test]
    fn status_json_uses_tendermint_0_34_strings_and_hex() {
        let value = to_json(&StatusResponse {
            node_info: NodeInfo {
                protocol_version: ProtocolVersion {
                    p2p: "8".to_owned(),
                    block: "11".to_owned(),
                    app: "0".to_owned(),
                },
                id: "9ab26a12cbdbebbfaa962841ae782a5459b4d704".to_owned(),
                listen_addr: "tcp://0.0.0.0:26656".to_owned(),
                network: "eld-testnet-tempelhof".to_owned(),
                version: "0.34.24".to_owned(),
                channels: "3020212223004038".to_owned(),
                moniker: "tendermint-1".to_owned(),
                other: NodeInfoOther {
                    tx_index: "on".to_owned(),
                    rpc_address: "tcp://0.0.0.0:26657".to_owned(),
                },
            },
            sync_info: SyncInfo {
                latest_block_hash: hex_upper(&[0xab, 0xcd]),
                latest_app_hash: String::new(),
                latest_block_height: 12.to_string(),
                latest_block_time: "2026-10-06T03:57:37.135126836Z".to_owned(),
                earliest_block_hash: String::new(),
                earliest_app_hash: String::new(),
                earliest_block_height: 1.to_string(),
                earliest_block_time: "1970-01-01T00:00:00Z".to_owned(),
                catching_up: false,
            },
            validator_info: ValidatorInfo {
                address: hex_upper(&[
                    0x8b, 0x81, 0xcc, 0x2b, 0xa4, 0x1d, 0x4c, 0x29, 0xd0, 0xa0, 0xf9, 0x01, 0x23,
                    0x39, 0x69, 0x93, 0x49, 0x1c, 0x3e, 0xa6,
                ]),
                pub_key: serde_json::json!({
                    "type": "tendermint/PubKeyEd25519",
                    "value": "7EtfyZfBMTZ+rh7zHE+swgcH6roeoRYOvdFMoDW9+eU="
                }),
                voting_power: 1.to_string(),
            },
        });

        assert_eq!(value["node_info"]["protocol_version"]["p2p"], "8");
        assert_eq!(value["node_info"]["protocol_version"]["block"], "11");
        assert_eq!(value["node_info"]["protocol_version"]["app"], "0");
        assert_eq!(value["sync_info"]["latest_block_hash"], "ABCD");
        assert_eq!(value["sync_info"]["latest_app_hash"], "");
        assert_eq!(value["sync_info"]["latest_block_height"], "12");
        assert_eq!(value["sync_info"]["earliest_block_height"], "1");
        assert_eq!(
            value["validator_info"]["address"],
            "8B81CC2BA41D4C29D0A0F90123396993491C3EA6"
        );
        assert_eq!(value["validator_info"]["voting_power"], "1");
    }

    #[test]
    fn block_id_hex_empty_and_zero_hash() {
        let empty = to_json(&RpcBlockId::from_block_id(&BlockId::default()));
        assert_eq!(empty["hash"], "");

        let zeros = to_json(&RpcBlockId::from_block_id(&BlockId {
            hash: vec![0; 32],
            part_set_header: Default::default(),
        }));
        assert_eq!(zeros["hash"], "0".repeat(64));
    }

    #[test]
    fn summary_header_json_uses_string_heights_and_uppercase_hex() {
        let header = sample_summary_header();
        let value = to_json(&RpcSummaryHeader::from_summary_header(&header));

        assert!(value.get("body").is_none());
        assert_eq!(value["end_height"], "10");
        assert_eq!(value["last_height_validators_changed"], "1");
        assert_eq!(value["last_height_consensus_params_changed"], "1");
        assert_eq!(
            value["summary_hash"],
            "24ADB8A1F5355DF7A0CF13B47F080F87A894A097D586564D2771BE81DF4BF505"
        );
        assert_eq!(
            value["body_hash"],
            "A606345E926BC749571988564AA8D506FFB506D5B0E40A2BFD6B819594A74146"
        );
        assert_eq!(value["app_hash"], hex_upper(header.app_hash.as_bytes()));
        assert_eq!(
            value["last_results_hash"],
            hex_upper(header.last_results_hash.as_bytes())
        );
        assert_eq!(
            value["validators_hash"],
            hex_upper(header.validators_hash.as_bytes())
        );
        assert_eq!(
            value["next_validators_hash"],
            hex_upper(header.next_validators_hash.as_bytes())
        );
        assert_eq!(
            value["consensus_hash"],
            hex_upper(header.consensus_hash.as_bytes())
        );
        assert_eq!(
            value["last_block_id"]["hash"],
            hex_upper(&header.last_block_id.hash)
        );
        assert_eq!(value["last_block_id"]["parts"]["total"], 1);

        assert_eq!(
            value["validators"]["validators"].as_array().map(Vec::len),
            Some(1)
        );
        let validator = &value["validators"]["validators"][0];
        assert_eq!(validator["voting_power"], 10);
        let address = validator["address"].as_str().unwrap();
        assert_eq!(address.to_ascii_uppercase(), address);
        assert_eq!(value["validators"]["proposer"]["address"], address);
        assert_eq!(
            value["next_validators"]["proposer"]["address"],
            value["next_validators"]["validators"][0]["address"]
        );

        assert_eq!(value["consensus_params"]["block"]["max_bytes"], "22020096");
        assert_eq!(value["consensus_params"]["block"]["max_gas"], "-1");
        assert_eq!(value["consensus_params"]["block"]["time_iota_ms"], "1000");
        assert_eq!(
            value["consensus_params"]["evidence"]["max_age_num_blocks"],
            "100000"
        );
        assert_eq!(
            value["consensus_params"]["evidence"]["max_age_duration"],
            "172800000000000"
        );
        assert_eq!(
            value["consensus_params"]["evidence"]["max_bytes"],
            "1048576"
        );
        assert_eq!(
            value["consensus_params"]["validator"]["pub_key_types"][0],
            "ed25519"
        );
        assert_eq!(value["consensus_params"]["version"]["app_version"], "0");
    }

    fn sample_summary_header() -> SummaryHeader {
        const PUB_JSON: &str = concat!(
            r#"{"type":"tendermint/PubKeyEd25519","value":""#,
            "AT/+aaL1eB0477Mud9JMm8Sh8BIvOYlPGC9KkIUmFaE=",
            r#""}"#,
        );
        let pub_key = unmarshal_pub_key(PUB_JSON).unwrap();
        let validators = ValidatorSet::new(vec![Validator::new(pub_key, 10)]).unwrap();
        let mut next_validators = validators.copy();
        next_validators.increment_proposer_priority(1).unwrap();
        SummaryHeader::build(
            SummaryInput {
                end_height: 10,
                last_block_id: BlockId {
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
                validators,
                next_validators,
                consensus_params: ConsensusParams::default_params(),
            },
            b"compressed-snapshot",
        )
        .unwrap()
    }
}
