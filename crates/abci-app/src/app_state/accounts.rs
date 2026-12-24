//! Wallet-account create and update against RocksDB.
//!
//! [`create_account`] reads the stored count, writes the account, and increments
//! the count. [`update_account`] writes the account and leaves the count alone.

use crate::storage::traits::CADOStorage;
use eld_app_common::account::Account;
use eld_app_common::cado::{CADOMetadata, CadoBody, CadoPath, CadoPathKey, CadoType};
use eld_app_common::constants::protocol::MAX_ACCOUNTS;
use eld_app_common::error::EldError;

/// Writes an updated wallet account. Does not change the account counter.
pub fn update_account<S: CADOStorage>(storage: &S, account: &Account) -> Result<(), EldError> {
    let path = CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address()))?;
    let existing =
        storage
            .get_cado_by_path(path.clone())?
            .ok_or_else(|| EldError::NotFoundError {
                resource_type: "account".to_string(),
                identifier: path.as_str().to_string(),
            })?;
    let serialized = bincode::serialize(account).map_err(|e| EldError::StorageError {
        operation: "serialize_account".to_string(),
        details: format!("Failed to serialize Account: {e}"),
    })?;
    let metadata = CADOMetadata::new(CadoType::Account, account.address().hex_with_prefix());
    let cado = CadoBody::mutable_updated(existing.hash_bytes(), serialized, metadata);
    storage.put_cado_type(path, cado)
}

/// Writes a new wallet account after checking [`MAX_ACCOUNTS`].
///
/// Reads the counter in the database, writes the account, then increments the counter.
pub fn create_account<S: CADOStorage>(storage: &S, account: &Account) -> Result<(), EldError> {
    let path = CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address()))?;
    if storage.get_cado_by_path(path.clone())?.is_some() {
        return Err(EldError::ValidationError {
            field: "account".to_string(),
            value: account.address().hex_with_prefix(),
            details: "account already exists".to_string(),
        });
    }
    let account_count = storage.get_cado_count(CadoType::Account)?;
    if account_count >= MAX_ACCOUNTS {
        return Err(EldError::ValidationError {
            field: "account_count".to_string(),
            value: account_count.to_string(),
            details: format!("account cap of {MAX_ACCOUNTS} reached"),
        });
    }

    let serialized = bincode::serialize(account).map_err(|e| EldError::StorageError {
        operation: "serialize_account".to_string(),
        details: format!("Failed to serialize Account: {e}"),
    })?;
    let metadata = CADOMetadata::new(CadoType::Account, account.address().hex_with_prefix());
    let cado = CadoBody::mutable_new(serialized, metadata);
    storage.put_cado_type(path, cado)?;
    storage.put_cado_count(CadoType::Account, account_count.saturating_add(1))
}

/// Updates the account when it exists, otherwise creates it.
pub fn put_account<S: CADOStorage>(storage: &S, account: &Account) -> Result<(), EldError> {
    let path = CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address()))?;
    if storage.get_cado_by_path(path)?.is_some() {
        update_account(storage, account)
    } else {
        create_account(storage, account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::rocksdb::RocksDBStorage;
    use eld_app_common::address::Address;
    use eld_app_common::coin::Coin;
    use eld_app_common::nonce::Nonce;
    use eld_app_common::validation::safe_deserialize_account_data;

    fn test_account(byte: u8, balance: u128) -> Account {
        let address = Address::parse_hex_str(&format!("0x{byte:040x}")).expect("address");
        Account::new(
            address,
            Coin::new(balance).expect("balance"),
            Nonce::new(Nonce::ZERO),
        )
    }

    #[test]
    fn create_account_writes_db_and_increments_count() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let storage = RocksDBStorage::new(dir.path()).expect("rocksdb");
        let account = test_account(1, 10);

        create_account(&storage, &account).expect("create");

        let path = CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address()))
            .expect("path");
        let cado = storage
            .get_cado_by_path(path)
            .expect("get")
            .expect("stored");
        let stored =
            safe_deserialize_account_data::<Account>(cado.data(), "test account").expect("account");
        assert_eq!(stored.balance().amount(), 10);
        assert_eq!(storage.get_cado_count(CadoType::Account).expect("count"), 1);
    }

    #[test]
    fn create_account_refuses_when_db_count_is_at_cap() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let storage = RocksDBStorage::new(dir.path()).expect("rocksdb");
        storage
            .put_cado_count(CadoType::Account, MAX_ACCOUNTS)
            .expect("put count");
        let account = test_account(2, 10);

        let err = create_account(&storage, &account).expect_err("cap");
        assert!(err.to_string().contains("account cap"));
        assert_eq!(
            storage.get_cado_count(CadoType::Account).expect("count"),
            MAX_ACCOUNTS
        );
        let path = CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address()))
            .expect("path");
        assert!(storage.get_cado_by_path(path).expect("get").is_none());
    }

    #[test]
    fn update_account_does_not_change_db_count() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let storage = RocksDBStorage::new(dir.path()).expect("rocksdb");
        let account = test_account(3, 10);
        create_account(&storage, &account).expect("create");

        update_account(&storage, &test_account(3, 25)).expect("update");

        assert_eq!(storage.get_cado_count(CadoType::Account).expect("count"), 1);
        let path = CadoPath::new(CadoType::Account, CadoPathKey::Address(*account.address()))
            .expect("path");
        let cado = storage
            .get_cado_by_path(path)
            .expect("get")
            .expect("stored");
        let stored =
            safe_deserialize_account_data::<Account>(cado.data(), "test account").expect("account");
        assert_eq!(stored.balance().amount(), 25);
    }

    #[test]
    fn two_creates_cannot_pass_the_last_slot() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let storage = RocksDBStorage::new(dir.path()).expect("rocksdb");
        storage
            .put_cado_count(CadoType::Account, MAX_ACCOUNTS - 1)
            .expect("put count");

        create_account(&storage, &test_account(4, 1)).expect("last slot");
        let err = create_account(&storage, &test_account(5, 1)).expect_err("cap");
        assert!(err.to_string().contains("account cap"));
        assert_eq!(
            storage.get_cado_count(CadoType::Account).expect("count"),
            MAX_ACCOUNTS
        );
    }

    #[test]
    fn put_account_creates_then_updates() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let storage = RocksDBStorage::new(dir.path()).expect("rocksdb");

        put_account(&storage, &test_account(6, 10)).expect("create");
        put_account(&storage, &test_account(6, 40)).expect("update");

        assert_eq!(storage.get_cado_count(CadoType::Account).expect("count"), 1);
        let path = CadoPath::new(
            CadoType::Account,
            CadoPathKey::Address(*test_account(6, 40).address()),
        )
        .expect("path");
        let cado = storage
            .get_cado_by_path(path)
            .expect("get")
            .expect("stored");
        let stored =
            safe_deserialize_account_data::<Account>(cado.data(), "test account").expect("account");
        assert_eq!(stored.balance().amount(), 40);
    }
}
