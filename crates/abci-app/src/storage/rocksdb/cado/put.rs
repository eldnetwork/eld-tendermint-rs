use crate::storage::cado_key_generator::CADOKeyGenerator;
use eld_app_common::cado::{CadoBody, CadoPath, CadoType};
use eld_app_common::error::EldError;
use rocksdb::{Transaction, TransactionDB};
use tracing::{error, info};

use super::super::RocksDBStorage;

impl RocksDBStorage {
    pub fn put_cadotype_by_path_with_tx(
        &self,
        path: CadoPath,
        cado_type: CadoBody,
        tx: &Transaction<'_, TransactionDB>,
    ) -> Result<(), EldError> {
        // Validate path for security issues
        Self::validate_cado_path_security_enhanced(&path)?;

        info!("Writing CADO type={}", cado_type.metadata().type_());

        // For mutable CADOs, we need to ensure the original key remains constant
        let original_key = if let Some(existing_value) = tx
            .get_cf(self.path_index_cf()?, path.as_str().as_bytes())
            .map_err(|e| EldError::StorageError {
                operation: "get_cf_path_index".to_string(),
                details: format!("Failed to read path index: {e}"),
            })? {
            // If we have an existing path index, use its original key
            String::from_utf8(existing_value).map_err(|e| EldError::StorageError {
                operation: "utf8_decode_existing_key".to_string(),
                details: format!("Invalid UTF-8 in existing key: {e}"),
            })?
        } else {
            // For new CADOs, generate keys
            match CADOKeyGenerator::generate_key(path.clone(), &cado_type) {
                Ok(key) => key,
                Err(e) => {
                    error!("{}", e.to_string());
                    return Err(EldError::StorageError {
                        operation: "key_generation".to_string(),
                        details: format!("Failed to generate CADO key: {e}"),
                    });
                }
            }
        };

        // Serialize the CADO type
        let value = cado_type.serialize_bin()?;

        // Write using the original key
        tx.put_cf(self.cado_cf()?, original_key.as_bytes(), &value)
            .map_err(|e| EldError::StorageError {
                operation: "put_cf_cado".to_string(),
                details: format!("Failed to write CADO to database: {e}"),
            })?;

        // Update path index
        tx.put_cf(
            self.path_index_cf()?,
            path.as_str().as_bytes(),
            original_key.as_bytes(),
        )
        .map_err(|e| EldError::StorageError {
            operation: "put_cf_path_index".to_string(),
            details: format!("Failed to update path index: {e}"),
        })?;

        // Update account counter
        if CadoType::parse_type(cado_type.metadata().type_()) == Some(CadoType::Account)
            && self.get_cado_by_path(path.clone())?.is_none()
        {
            let count = self.get_account_count_with_tx(tx)?;
            self.put_account_count_with_tx(count + 1, tx)?;
        }

        // Update namespace counter
        if CadoType::parse_type(cado_type.metadata().type_()) == Some(CadoType::Namespace)
            && self.get_cado_by_path(path.clone())?.is_none()
        {
            let count = self.get_namespace_count_with_tx(tx)?;
            self.put_namespace_count_with_tx(count + 1, tx)?;
        }

        Ok(())
    }
}
