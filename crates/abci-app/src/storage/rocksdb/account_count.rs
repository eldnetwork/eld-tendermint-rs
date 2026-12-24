use eld_app_common::error::EldError;
use rocksdb::Transaction;

use super::RocksDBStorage;
use super::keys::ACCOUNT_COUNT_KEY;

impl RocksDBStorage {
    /// Committed wallet-account count. Missing meta is treated as zero.
    pub fn get_account_count(&self) -> Result<u64, EldError> {
        let cf = self.cf_handle("default")?;
        match self
            .db
            .get_cf(cf, ACCOUNT_COUNT_KEY)
            .map_err(|e| EldError::StorageError {
                operation: "get_account_count_meta".to_string(),
                details: format!("Failed to read account count meta: {e}"),
            })? {
            Some(bytes) => Self::decode_u64_meta(&bytes),
            None => Ok(0),
        }
    }

    pub fn get_account_count_with_tx(
        &self,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<u64, EldError> {
        let cf = self.cf_handle("default")?;
        match tx
            .get_cf(cf, ACCOUNT_COUNT_KEY)
            .map_err(|e| EldError::StorageError {
                operation: "get_account_count_meta_with_tx".to_string(),
                details: format!("Failed to read account count meta: {e}"),
            })? {
            Some(bytes) => Self::decode_u64_meta(&bytes),
            None => Ok(0),
        }
    }

    pub fn put_account_count(&self, count: u64) -> Result<(), EldError> {
        let cf = self.cf_handle("default")?;
        self.db
            .put_cf(cf, ACCOUNT_COUNT_KEY, count.to_le_bytes())
            .map_err(|e| EldError::StorageError {
                operation: "put_account_count_meta".to_string(),
                details: format!("Failed to write account count meta: {e}"),
            })
    }

    pub fn put_account_count_with_tx(
        &self,
        count: u64,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<(), EldError> {
        let cf = self.cf_handle("default")?;
        tx.put_cf(cf, ACCOUNT_COUNT_KEY, count.to_le_bytes())
            .map_err(|e| EldError::StorageError {
                operation: "put_account_count_meta_with_tx".to_string(),
                details: format!("Failed to write account count meta: {e}"),
            })
    }
}
