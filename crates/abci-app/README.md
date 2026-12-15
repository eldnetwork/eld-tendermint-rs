# eld-abci-app

Eld ABCI application library. Ported slice-by-slice from `eld-chain` `node_app`. Experimental; not on crates.io (`publish = false`).

Protocol types: [`eld-app-common`](../app-common/README.md). HTTP helpers: [`eld-app-client`](../app-client/README.md).

## Modules (so far)

| Module | Role |
|---|---|
| `config` | `AppConfig`, `ConsensusConfig`, `NodeRuntimeConfig`, `StorageLimits`, `resolve_db_path`, JSON loaders |
| `errors` | Fatal/recoverable handlers, ABCI `ResponseCheckTx` / `ResponseDeliverTx` error builders |
| `node_identity` | `LocalNodeIdentity`, Tendermint `/status` fetch, capacity-validator wallet env |
| `sys_disk` | `statvfs` usage and directory tree size |
| `broadcast_log` | Log `broadcast_tx_commit` deliver_tx events |
| `pagination` | `PaginationParams`, `PaginatedResult`, `PrefixQueryOptions` (untangled from Axum API for storage) |
| `storage` | RocksDB account/CADO/pinboard storage, hybrid storage, traits, rate limiter (pinboard prune/GC workers stay in `eld-node`) |
| `app_state` | `AppState`, tip/hash/snapshots, state trie, live pins (unit tests stay in `eld-node`) |
| `indexer` | `IndexedTransaction`, `IndexedEvent`, `TransactionStatus` wire types |
| `content` | `ContentTempStorage` trait |
| `capacity` | `CapacityManager`, registration, challenge validator, missing-content tracker, `on_ready` |

`eld-node` in eld-chain re-exports these modules for existing `crate::…` paths.
