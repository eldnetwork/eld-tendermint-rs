# eld-app-client

HTTP / JSON-RPC helpers for talking to an Eld node’s Tendermint RPC (ABCI queries, blocks, broadcast).

Ported from `eld-chain` `eld-client` (`api::abci`). Experimental; not on crates.io (`publish = false`).

Protocol types live in [`eld-app-common`](../app-common/README.md). Wallet files, CWD config, and the high-level `ChainClient` facade remain in [`eld-client`](https://github.com/eldnetwork/eld-chain/tree/main/client) for now.

## Modules

| Module | Role |
|---|---|
| `api::abci` | `AbciHttpApi`, summary / tx-by-hash parsing, `broadcast_tx_commit` helpers |
| `time` | `to_timespec` for Tendermint `Time` |

## Add to your project

From this workspace:

```toml
eld-app-client = { path = "../app-client" }
```

From the sibling `eld-chain` workspace:

```toml
eld-app-client = { path = "../../eld-tendermint-rs/crates/app-client", version = "0.0.1" }
```

Rust imports use `eld_app_client`.

## License

Apache-2.0. Copyright Eld network. See [LICENSE](../../LICENSE).
