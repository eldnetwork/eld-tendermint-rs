use eld_app_common::error::EldError;
use rocksdb::Transaction;

use super::RocksDBStorage;
use super::keys::NAMESPACE_COUNT_KEY;

impl RocksDBStorage {
    /// Committed namespace count. Missing meta is treated as zero.
    pub fn get_namespace_count(&self) -> Result<u64, EldError> {
        let cf = self.cf_handle("default")?;
        match self
            .db
            .get_cf(cf, NAMESPACE_COUNT_KEY)
            .map_err(|e| EldError::StorageError {
                operation: "get_namespace_count_meta".to_string(),
                details: format!("Failed to read namespace count meta: {e}"),
            })? {
            Some(bytes) => Self::decode_u64_meta(&bytes),
            None => Ok(0),
        }
    }

    #[allow(dead_code)] // read during namespace writes once count tracking is wired in
    pub fn get_namespace_count_with_tx(
        &self,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<u64, EldError> {
        let cf = self.cf_handle("default")?;
        match tx
            .get_cf(cf, NAMESPACE_COUNT_KEY)
            .map_err(|e| EldError::StorageError {
                operation: "get_namespace_count_meta_with_tx".to_string(),
                details: format!("Failed to read namespace count meta: {e}"),
            })? {
            Some(bytes) => Self::decode_u64_meta(&bytes),
            None => Ok(0),
        }
    }

    pub fn put_namespace_count(&self, count: u64) -> Result<(), EldError> {
        let cf = self.cf_handle("default")?;
        self.db
            .put_cf(cf, NAMESPACE_COUNT_KEY, count.to_le_bytes())
            .map_err(|e| EldError::StorageError {
                operation: "put_namespace_count_meta".to_string(),
                details: format!("Failed to write namespace count meta: {e}"),
            })
    }

    pub fn put_namespace_count_with_tx(
        &self,
        count: u64,
        tx: &Transaction<'_, rocksdb::TransactionDB>,
    ) -> Result<(), EldError> {
        let cf = self.cf_handle("default")?;
        tx.put_cf(cf, NAMESPACE_COUNT_KEY, count.to_le_bytes())
            .map_err(|e| EldError::StorageError {
                operation: "put_namespace_count_meta_with_tx".to_string(),
                details: format!("Failed to write namespace count meta: {e}"),
            })
    }
}
