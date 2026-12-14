//! Prost messages generated from the Eld Tendermint `v0.34.24-eld.3` protos.
//!
//! Regenerate with `scripts/gen-proto.sh`. Do not edit files under `src/prost/`.

#![allow(clippy::large_enum_variant)]

pub mod abci {
    include!("prost/tendermint.abci.rs");
}

pub mod blockchain {
    include!("prost/tendermint.blockchain.rs");
}

pub mod consensus {
    include!("prost/tendermint.consensus.rs");
}

pub mod content {
    include!("prost/tendermint.content.rs");
}

pub mod constants;

pub mod crypto {
    include!("prost/tendermint.crypto.rs");
}

pub mod libs {
    pub mod bits {
        include!("prost/tendermint.libs.bits.rs");
    }
}

pub mod mempool {
    include!("prost/tendermint.mempool.rs");
}

pub mod p2p {
    include!("prost/tendermint.p2p.rs");
}

pub mod privval {
    include!("prost/tendermint.privval.rs");
}

pub mod rpc {
    pub mod grpc {
        include!("prost/tendermint.rpc.grpc.rs");
    }
}

pub mod state {
    include!("prost/tendermint.state.rs");
}

pub mod statesync {
    include!("prost/tendermint.statesync.rs");
}

pub mod store {
    include!("prost/tendermint.store.rs");
}

pub mod types {
    include!("prost/tendermint.types.rs");
}

pub mod version {
    include!("prost/tendermint.version.rs");
}
