# eld-app-client

HTTP / JSON-RPC helpers for talking to an Eld node (Tendermint RPC, node app REST), plus `ClientConfig`, wallet store paths, and the high-level `ChainClient` facade.

Ported from `eld-chain` `eld-client`. Experimental; not on crates.io (`publish = false`).

Protocol types live in [`eld-app-common`](../app-common/README.md). Process logging re-exports and crate examples remain in [`eld-client`](https://github.com/eldnetwork/eld-chain/tree/main/client) for now (`eld-client` re-exports this crate).

## Modules

| Module | Role |
|---|---|
| `api::abci` | `AbciHttpApi`, summary / tx-by-hash parsing, `broadcast_tx_commit` helpers |
| `api::rest` | `AppApi`, pinboard/namespace JSON DTOs, faucet HTTP |
| `config` | `ClientConfig`, `ClientSetup`, consensus/fee JSON loading |
| `endpoint` | HTTP base URL resolution for node / app / faucet |
| `facade` | `ChainClient`, `SubmittedTx`, `NamespaceLookup` |
| `wallet_store_config` | Local `wallets.json` path and load helpers |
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
