# eld-app-common

Protocol types, transaction wire format, and validation for the [Eld](https://github.com/eldnetwork/eld-chain) app.

This is the shared on-chain type layer used by the ABCI app (and later the one-binary node). It was ported from `eld-chain`’s `eld-common`. Experimental; not on crates.io (`publish = false`).

`eld-common` in the sibling `eld-chain` repo remains a thin re-export for callers that still need Tendermint/`abci-rs` helpers (`to_timespec`, ABCI `create_event_attribute`). Tendermint consensus types stay in `eld-tendermint-types` / `eld-tendermint-proto`.

HTTP clients, config, and wallet file I/O live in [`eld-client`](https://github.com/eldnetwork/eld-chain/tree/main/client).

## Modules

| Area | Main types | Role |
|---|---|---|
| Identity | `Address`, `PublicKey`, `Wallet` | Addresses, Ed25519 keys, signing identity |
| Value | `Coin`, `Nonce`, `FeeConfig` | Balances, fees, nonces |
| Transactions | `Tx`, `validation`, `EldError` | Wire format, parsing, validation |
| State / CADO | `Account`, `CadoBody`, `StakingAccount` | On-chain state and CADO paths |
| Capacity | `ChunkProof`, `CapacitySeed`, `SlotAllocator` | Storage proofs and on-disk slot maps |
| App types | `pinboard`, `namespace` | Pinboard paths, namespace registry |
| IDs | `ContentId`, `ManifestId`, `ChallengeId`, … | Typed content and proof identifiers |
| Logging | `logging` | Field sanitizers for logs (no subscriber setup) |

- **Wire format** — transaction signing and ABCI payloads use `serde_json`; CADO bytes use `bincode` (see [Encoding](#encoding)).

### Supporting modules

| Module | Purpose |
|---|---|
| `constants` | Protocol limits, CADO path segments, ABCI query path names |
| `protocol_constants` | Genesis `app_state` parameters (fees, epoch geometry, …) |
| `hex_encoding` | Shared hex parse/emit for typed IDs |

## Add to your project

From the `eld-tendermint-rs` workspace:

```toml
eld-app-common = { path = "../app-common" }
```

From the sibling `eld-chain` workspace (path pin; same checkout as the node):

```toml
eld-app-common = { path = "../../eld-tendermint-rs/crates/app-common", version = "0.0.1" }
```

Most `eld-chain` crates still depend on `eld-common`, which re-exports this crate. Rust imports use the underscore name: `eld_app_common` (or `eld_common` via the facade).

## Quick start

```rust
use eld_app_common::Address;

fn main() -> Result<(), eld_app_common::error::EldError> {
    let address = Address::parse_hex_str("0x1234567890abcdef1234567890abcdef12345678")?;
    assert_eq!(address.hex().len(), 40);
    Ok(())
}
```

## Encoding

v0 uses two codecs on the wire.

| Codec | Used for |
|---|---|
| **serde_json** | Transaction signing and mempool/block bytes (UTF-8 hex of signed JSON). HTTP, config, wallets. `Coin` amounts are decimal strings. |
| **bincode** | CADO payload bytes, GossipSub sync messages (in the node), persisted pinboard metadata. |

## Hex and typed IDs

Domain types store raw bytes. String form is for JSON, logs, and CLI input. Canonical output is lowercase hex.

**Parse:** accept an optional `0x` / `0X` prefix and case-insensitive hex of the exact byte length.

**Display / serde:** keep the historical wire form per type (`Address` and some IDs use a `0x` prefix on output; others do not). See `hex_encoding` and the type docs. Canonical copy of the table: [`eld-chain` `common/TYPE_DESIGN.md`](https://github.com/eldnetwork/eld-chain/blob/main/common/TYPE_DESIGN.md).

Account addresses are `SHA-256(ed25519_verifying_key)[..20]`.

## Wallets and security

`wallet::Wallet` is the Ed25519 signing identity for building transactions. **Private keys are not stored in this crate** — wallet JSON files and file permissions are handled by [`eld-client`](https://github.com/eldnetwork/eld-chain/tree/main/client#wallets-and-security).

- Do **not** commit wallet files or log serialized key material.
- Report security issues via the node / app workspace security policy.

## Documentation

| File | Purpose |
|---|---|
| [CHANGELOG.md](../../CHANGELOG.md) | Node / workspace changelog (includes this crate) |
| [LICENSE](../../LICENSE) | Apache-2.0 (workspace) |

## License

Apache-2.0. Copyright Eld network. See [LICENSE](../../LICENSE).
