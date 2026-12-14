# eld-app-common

Shared Eld application types used by the ABCI app (and later the one-binary node).

This crate is filled stepwise from `eld-chain`’s `eld-common`.

**Layer 0:** `error`, `constants`, `hex_encoding`, `nonce`, `logging`, `utils`

**Layer 1:** `coin`, `content_id`, `manifest_id`, `node_id`, `challenge_id`, `capacity_seed`, `capacity_merkle_root`

**Layer 2:** `public_key`, `address` (no `TxPublicKey` dependency; that conversion stays in `eld-common` `tx`)

**Layer 3:** `account`, `staking_account`, `validator` (`DeserializableBin` impls stay in `eld-common` `cado`)

**Layer 4:** `tx` (envelope / parts / payloads / event), `capacity_proof`, namespace slug helpers.

**Layer 5:** `capacity/` (merkle tree, slot allocator, config), `capacity_challenge`.

**Layer 6:** `cado` (paths, envelopes, `DeserializableBin`). `NamespaceRecord` stays in `eld-common`.

Tendermint consensus types stay in `eld-tendermint-types` / `eld-tendermint-proto`. Do not put fee into those crates.
