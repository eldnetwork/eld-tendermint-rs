use eld_app_common::error::EldError;
use rocksdb::{Direction, IteratorMode, ReadOptions, Transaction};

use super::RocksDBStorage;
use super::keys::DUMMY_ROCKSDB_PAYLOAD;

/// Heights `[start, end)` of epochs whose end height sits in
/// `(start_exclusive, end_exclusive]`. Same epoch set as `prune_data_between`.
pub fn verified_proof_prune_heights(
    start_exclusive: i64,
    end_exclusive: i64,
    blocks_per_epoch: i64,
) -> Option<(u64, u64)> {
    if blocks_per_epoch <= 0 || start_exclusive >= end_exclusive {
        return None;
    }
    let first = start_exclusive.div_euclid(blocks_per_epoch);
    let last = end_exclusive.div_euclid(blocks_per_epoch).saturating_sub(1);
    if first < 0 || first > last {
        return None;
    }
    let start = u64::try_from(first.saturating_mul(blocks_per_epoch)).ok()?;
    let end = u64::try_from(last.saturating_add(1).saturating_mul(blocks_per_epoch)).ok()?;
    Some((start, end))
}

fn height_key_u64(challenge_height: i64) -> Result<u64, EldError> {
    u64::try_from(challenge_height).map_err(|_| EldError::StorageError {
        operation: "verified_proof_height".to_string(),
        details: format!("challenge height {challenge_height} is negative"),
    })
}

impl RocksDBStorage {
    /// Key for verified-proof submission claim rows (`vp_submit:` prefix avoids collisions).
    pub(crate) fn verified_proof_submission_claim_key(
        sender_address_hex: &str,
        challenge_id: &str,
    ) -> Vec<u8> {
        format!(
            "vp_submit:{}:{}",
            sender_address_hex.to_ascii_lowercase(),
            challenge_id
        )
        .into_bytes()
    }

    /// Persist `(sender, challenge_id)` if absent; return `true` on first claim, `false` if already present.
    /// Used by [`HybridStorage`](crate::storage::hybrid_storage::HybridStorage) via
    /// [`VerifiedProofSubmissionClaimStorage`](crate::storage::traits::VerifiedProofSubmissionClaimStorage).
    pub fn insert_verified_proof_submission_claim(
        &self,
        sender_address_hex: &str,
        challenge_id: &str,
    ) -> Result<bool, EldError> {
        let cf = self.verified_proof_submissions_cf()?;
        let key = Self::verified_proof_submission_claim_key(sender_address_hex, challenge_id);
        if self
            .db
            .get_cf(cf, &key)
            .map_err(|e| EldError::StorageError {
                operation: "verified_proof_submission_get".to_string(),
                details: e.to_string(),
            })?
            .is_some()
        {
            return Ok(false);
        }
        self.db
            .put_cf(cf, &key, DUMMY_ROCKSDB_PAYLOAD)
            .map_err(|e| EldError::StorageError {
                operation: "verified_proof_submission_put".to_string(),
                details: e.to_string(),
            })?;
        Ok(true)
    }

    /// Returns `true` if `(sender, challenge_id)` was already claimed (no write).
    pub fn has_verified_proof_submission_claim(
        &self,
        sender_address_hex: &str,
        challenge_id: &str,
    ) -> Result<bool, EldError> {
        let cf = self.verified_proof_submissions_cf()?;
        let key = Self::verified_proof_submission_claim_key(sender_address_hex, challenge_id);
        Ok(self
            .db
            .get_cf(cf, &key)
            .map_err(|e| EldError::StorageError {
                operation: "verified_proof_submission_has".to_string(),
                details: e.to_string(),
            })?
            .is_some())
    }

    /// Key for on-chain rewarded challenge dedup (`vp_rewarded:{challenge_height}:{challenge_id}`).
    pub(crate) fn verified_proof_challenge_rewarded_key(
        challenge_height: u64,
        challenge_id: &str,
    ) -> Vec<u8> {
        format!("vp_rewarded:{challenge_height:016x}:{challenge_id}").into_bytes()
    }

    fn verified_proof_key_present(&self, key: &[u8], operation: &str) -> Result<bool, EldError> {
        let cf = self.verified_proof_submissions_cf()?;
        self.db
            .get_cf(cf, key)
            .map_err(|e| EldError::StorageError {
                operation: operation.to_string(),
                details: e.to_string(),
            })
            .map(|v| v.is_some())
    }

    pub fn is_verified_proof_challenge_rewarded(
        &self,
        challenge_id: &str,
        challenge_height: i64,
    ) -> Result<bool, EldError> {
        let height = height_key_u64(challenge_height)?;
        let key = Self::verified_proof_challenge_rewarded_key(height, challenge_id);
        self.verified_proof_key_present(&key, "verified_proof_challenge_rewarded_get")
    }

    pub fn put_verified_proof_challenge_rewarded_with_tx(
        &self,
        challenge_id: &str,
        challenge_height: i64,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<(), EldError> {
        let cf = self.verified_proof_submissions_cf()?;
        let height = height_key_u64(challenge_height)?;
        let key = Self::verified_proof_challenge_rewarded_key(height, challenge_id);
        tx.put_cf(cf, &key, DUMMY_ROCKSDB_PAYLOAD)
            .map_err(|e| EldError::StorageError {
                operation: "verified_proof_challenge_rewarded_put".to_string(),
                details: e.to_string(),
            })
    }

    /// Key for on-chain failed-proof dedup (`vp_failed:{challenge_height}:{challenge_id}`).
    pub(crate) fn verified_proof_challenge_failed_key(
        challenge_height: u64,
        challenge_id: &str,
    ) -> Vec<u8> {
        format!("vp_failed:{challenge_height:016x}:{challenge_id}").into_bytes()
    }

    pub fn is_verified_proof_challenge_failed(
        &self,
        challenge_id: &str,
        challenge_height: i64,
    ) -> Result<bool, EldError> {
        let height = height_key_u64(challenge_height)?;
        let key = Self::verified_proof_challenge_failed_key(height, challenge_id);
        self.verified_proof_key_present(&key, "verified_proof_challenge_failed_get")
    }

    pub fn put_verified_proof_challenge_failed_with_tx(
        &self,
        challenge_id: &str,
        challenge_height: i64,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<(), EldError> {
        let cf = self.verified_proof_submissions_cf()?;
        let height = height_key_u64(challenge_height)?;
        let key = Self::verified_proof_challenge_failed_key(height, challenge_id);
        tx.put_cf(cf, &key, DUMMY_ROCKSDB_PAYLOAD)
            .map_err(|e| EldError::StorageError {
                operation: "verified_proof_challenge_failed_put".to_string(),
                details: e.to_string(),
            })
    }

    fn delete_verified_proof_keys_in_height_range(
        &self,
        prefix: &str,
        start_height: u64,
        end_height_exclusive: u64,
    ) -> Result<(), EldError> {
        if start_height >= end_height_exclusive {
            return Ok(());
        }
        let cf = self.verified_proof_submissions_cf()?;
        let lower = format!("{prefix}:{start_height:016x}:").into_bytes();
        let upper = format!("{prefix}:{end_height_exclusive:016x}:").into_bytes();
        let mut readopts = ReadOptions::default();
        readopts.set_iterate_lower_bound(lower.clone());
        readopts.set_iterate_upper_bound(upper);
        let iter = self.db.iterator_cf_opt(
            cf,
            readopts,
            IteratorMode::From(lower.as_slice(), Direction::Forward),
        );
        let mut keys = Vec::new();
        for item in iter {
            let (key, _) = item.map_err(|e| EldError::StorageError {
                operation: "verified_proof_prune_iter".to_string(),
                details: e.to_string(),
            })?;
            keys.push(key.to_vec());
        }
        for key in keys {
            self.db
                .delete_cf(cf, key)
                .map_err(|e| EldError::StorageError {
                    operation: "verified_proof_prune_delete".to_string(),
                    details: e.to_string(),
                })?;
        }
        Ok(())
    }

    /// Delete rewarded and failed proof keys whose challenge height is in `[start, end)`.
    pub fn prune_verified_proof_keys_in_height_range(
        &self,
        start_height: u64,
        end_height_exclusive: u64,
    ) -> Result<(), EldError> {
        self.delete_verified_proof_keys_in_height_range(
            "vp_rewarded",
            start_height,
            end_height_exclusive,
        )?;
        self.delete_verified_proof_keys_in_height_range(
            "vp_failed",
            start_height,
            end_height_exclusive,
        )
    }
}

impl crate::storage::traits::VerifiedProofRewardDedupStorage for RocksDBStorage {
    fn is_verified_proof_challenge_rewarded(
        &self,
        challenge_id: &str,
        challenge_height: i64,
    ) -> Result<bool, EldError> {
        RocksDBStorage::is_verified_proof_challenge_rewarded(self, challenge_id, challenge_height)
    }

    fn put_verified_proof_challenge_rewarded_with_tx(
        &self,
        challenge_id: &str,
        challenge_height: i64,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<(), EldError> {
        RocksDBStorage::put_verified_proof_challenge_rewarded_with_tx(
            self,
            challenge_id,
            challenge_height,
            tx,
        )
    }

    fn is_verified_proof_challenge_failed(
        &self,
        challenge_id: &str,
        challenge_height: i64,
    ) -> Result<bool, EldError> {
        RocksDBStorage::is_verified_proof_challenge_failed(self, challenge_id, challenge_height)
    }

    fn put_verified_proof_challenge_failed_with_tx(
        &self,
        challenge_id: &str,
        challenge_height: i64,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<(), EldError> {
        RocksDBStorage::put_verified_proof_challenge_failed_with_tx(
            self,
            challenge_id,
            challenge_height,
            tx,
        )
    }

    fn prune_verified_proof_keys_in_height_range(
        &self,
        start_height: u64,
        end_height_exclusive: u64,
    ) -> Result<(), EldError> {
        RocksDBStorage::prune_verified_proof_keys_in_height_range(
            self,
            start_height,
            end_height_exclusive,
        )
    }
}
