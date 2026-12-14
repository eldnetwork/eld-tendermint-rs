# eld-abci-app

Eld ABCI application library. Ported slice-by-slice from `eld-chain` `node_app`. Experimental; not on crates.io (`publish = false`).

Protocol types: [`eld-app-common`](../app-common/README.md). HTTP helpers: [`eld-app-client`](../app-client/README.md).

## Modules (so far)

| Module | Role |
|---|---|
| `config` | `AppConfig`, `ConsensusConfig`, `NodeRuntimeConfig`, `StorageLimits`, `resolve_db_path`, JSON loaders |

`eld-node` in eld-chain re-exports `config` for existing `crate::config` paths.
