# eld-app-client

HTTP / JSON-RPC helpers for talking to an Eld node (Tendermint RPC, node app REST), plus `ClientConfig`, wallet store paths, and the high-level `ChainClient` facade.

Ported from `eld-chain` `eld-client`. Experimental; not on crates.io (`publish = false`).

Protocol types live in [`eld-app-common`](../app-common/README.md). [`eld-client`](https://github.com/eldnetwork/eld-chain/tree/main/client) re-exports this crate and keeps logging helpers / packaging for the eld-chain workspace.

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

## Quick start

Copy [config/config.json.example](config/config.json.example) to `config/config.json` (and, for signing, provide `config/consensus_config.json` plus `wallets/wallets.json`).

Query an account:

```rust,no_run
use eld_app_client::config::ClientConfig;
use eld_app_client::ChainClient;
use eld_app_common::fee::FeeConfig;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = ClientConfig::from_file("config/config.json")?;
    let client = ChainClient::new(config, FeeConfig::default());
    if let Some(account) = client
        .get_account("0x1234567890123456789012345678901234567890".into())
        .await?
    {
        println!("balance={}", account.balance().amount());
        println!("nonce={}", account.nonce().value());
    }
    Ok(())
}
```

Sign and broadcast a transfer (needs wallets + consensus fee config):

```rust,no_run
use eld_app_client::config::{get_client_setup, WALLETS_PATH};
use eld_app_client::ChainClient;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let setup = get_client_setup()?;
    let client = ChainClient::with_wallets(setup.config, setup.fee_config, WALLETS_PATH)?;
    let submitted = client
        .transfer(
            "my-wallet".into(),
            "0xabcdefabcdefabcdefabcdefabcdefabcdefabcd".into(),
            1_000,
        )
        .await?;
    println!("tx_hash={}", submitted.tx_hash);
    Ok(())
}
```

## Config file

Default path: `config/config.json`. See [config/config.json.example](config/config.json.example).

| Field | Purpose |
|---|---|
| `node_host`, `node_port` | Tendermint RPC when `node_url` is unset |
| `node_url` | Optional full RPC base URL (overrides host/port) |
| `app_port` | Node app REST port when `app_url` is unset |
| `app_url` | Optional full app REST base URL |
| `faucet_host`, `faucet_port`, `faucet_end_point` | Faucet when `faucet_url` is unset |
| `faucet_url` | Optional full faucet base URL |
| `chain_id` | Chain ID (often merged from `consensus_config.json` by binaries) |

Fee settings for signing live in `config/consensus_config.json` (`ClientSetup` / `get_client_setup` load both files).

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
