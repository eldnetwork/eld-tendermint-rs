# eld-app-common

Shared Eld application types used by the ABCI app (and later the one-binary node).

This crate is filled stepwise from `eld-chain`’s `eld-common`. Layer 0:

- `error` — `EldError` and helpers
- `constants` — compile-time protocol and path constants
- `hex_encoding` — fixed-length hex parse/emit for typed IDs
- `nonce` — account nonce
- `logging` — log field sanitizers
- `utils` — small JSON helpers

Tendermint consensus types stay in `eld-tendermint-types` / `eld-tendermint-proto`. Do not put app balances, txs, or accounts into those crates.
