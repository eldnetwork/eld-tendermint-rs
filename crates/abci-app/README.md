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

`eld-node` in eld-chain re-exports these modules for existing `crate::…` paths.
