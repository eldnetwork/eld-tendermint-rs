//! v0 blockchain reactor on channel `0x40`.
//!
//! `poll` sends `StatusRequest` the first time a peer appears, then
//! `BlockRequest` for a peer that is taller than this store. `handle` answers
//! requests and applies a block only at `store.height() + 1`. A bad commit or a
//! height outside the requested window returns `false` so the switch stops that
//! peer. The tip height reported by peers is left unapplied so consensus can
//! take over (Go fast sync stops at `maxPeerHeight - 1`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};

use eld_tendermint_p2p::{ChannelDescriptor, Switch};
use eld_tendermint_proto::blockchain::{self, Message};
use eld_tendermint_state::{
    App, CommitEvents, IndexTxs, State, StateStore, apply_block, validate_block,
};
use eld_tendermint_store::{BlockStore, Db};
use eld_tendermint_types::{BLOCK_PART_SIZE_BYTES, Block, BlockId, Commit, CommitSig};
use prost::Message as ProstMessage;

use crate::error::Error;
use crate::pool::{Incoming, Pool};

/// `BlockchainChannel`.
pub const BLOCKCHAIN_CHANNEL: u8 = 0x40;

/// `MaxBlockSizeBytes` plus the Go `BlockResponse` prefix (4 + 1).
const RECV_MESSAGE_CAPACITY: usize = 104_857_600 + 5;

/// Channel list from `Reactor.GetChannels`. Register this before `add_peer`.
#[must_use]
pub fn channel_descriptors() -> Vec<ChannelDescriptor> {
    vec![ChannelDescriptor {
        id: BLOCKCHAIN_CHANNEL,
        priority: 5,
        send_queue_capacity: 1000,
        recv_message_capacity: RECV_MESSAGE_CAPACITY,
    }]
}

struct Inner<A: App, D: Db> {
    blocks: Arc<BlockStore<D>>,
    states: Arc<StateStore<D>>,
    state: State,
    app: A,
    pool: Pool,
    tx_index: Option<Arc<dyn IndexTxs>>,
    events: Option<Arc<dyn CommitEvents>>,
}

/// Fast-sync pool on a [`Switch`].
pub struct Reactor<A: App, D: Db> {
    inner: Arc<Mutex<Inner<A, D>>>,
}

impl<A: App, D: Db> Clone for Reactor<A, D> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<A: App, D: Db> Reactor<A, D> {
    #[must_use]
    pub fn new(
        blocks: Arc<BlockStore<D>>,
        states: Arc<StateStore<D>>,
        state: State,
        app: A,
        tx_index: Option<Arc<dyn IndexTxs>>,
        events: Option<Arc<dyn CommitEvents>>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                blocks,
                states,
                state,
                app,
                pool: Pool::new(),
                tx_index,
                events,
            })),
        }
    }

    /// Block-store height. An empty store is 0.
    #[must_use]
    pub fn height(&self) -> i64 {
        lock(&self.inner).blocks.height()
    }

    /// App hash of the state last applied by this reactor.
    #[must_use]
    pub fn app_hash(&self) -> Vec<u8> {
        lock(&self.inner).state.app_hash.clone()
    }

    /// `BlockRequest` messages this reactor has queued.
    #[must_use]
    pub fn block_requests_sent(&self) -> u64 {
        lock(&self.inner).pool.requests_sent()
    }

    /// Height advertised by `peer_id`, once a `StatusResponse` has arrived.
    #[must_use]
    pub fn peer_height(&self, peer_id: &str) -> Option<i64> {
        lock(&self.inner).pool.peer(peer_id).map(|peer| peer.height)
    }

    /// Committed state last applied by this reactor.
    #[must_use]
    pub fn state(&self) -> State {
        lock(&self.inner).state.clone()
    }

    /// Go `BlockPool.IsCaughtUp` against this store's height.
    #[must_use]
    pub fn is_caught_up(&self) -> bool {
        let inner = lock(&self.inner);
        inner.pool.is_caught_up(inner.blocks.height())
    }

    /// Votes that finalized `height`, for `SwitchToConsensus`.
    ///
    /// Prefers a real seen commit, then the next block's `last_commit` (buffered
    /// or stored), then `LoadBlockCommit`.
    #[must_use]
    pub fn last_commit_for_switch(&self, height: i64) -> Option<Commit> {
        let inner = lock(&self.inner);
        commit_for_switch(&inner, height)
    }

    /// State and commit for [`SwitchToConsensus`] when both are ready.
    ///
    /// Ready when the commit for the applied height is available, and either
    /// [`Self::is_caught_up`] or the peer tip is already buffered (its
    /// `last_commit` is what handoff needs; peers may drop after delivering it).
    /// Height 0 uses an empty commit once caught up (no prior block).
    #[must_use]
    pub fn ready_for_consensus(&self) -> Option<(State, Commit)> {
        let inner = lock(&self.inner);
        let height = inner.blocks.height();
        if height == 0 {
            if !inner.pool.is_caught_up(height) {
                return None;
            }
            return Some((
                inner.state.clone(),
                Commit {
                    height: 0,
                    round: 0,
                    block_id: BlockId::default(),
                    signatures: Vec::new(),
                },
            ));
        }
        let commit = commit_for_switch(&inner, height)?;
        let tip_buffered = inner.pool.buffered_last_commit(height + 1).is_some();
        if !inner.pool.is_caught_up(height) && !tip_buffered {
            return None;
        }
        Some((inner.state.clone(), commit))
    }

    /// Send status and block requests for the peers on `switch`.
    ///
    /// Returns `true` when this poll greeted a peer, requested a block, applied a
    /// ready block, or stopped a peer.
    pub fn poll(&self, switch: &Switch) -> bool {
        let mut inner = lock(&self.inner);
        let live: HashSet<String> = switch.peers().into_iter().map(|peer| peer.id).collect();
        inner.pool.forget_absent(&live);
        let greet: Vec<String> = live
            .iter()
            .filter(|id| inner.pool.greet(id))
            .cloned()
            .collect();
        let our_height = inner.blocks.height();
        let requests = inner.pool.requests(our_height);
        for (peer_id, height) in &requests {
            inner.pool.mark_requested(peer_id, *height);
        }
        let ready = inner.apply_ready();
        drop(inner);

        let mut did_work = !greet.is_empty() || !requests.is_empty() || !ready.is_empty();
        for peer_id in greet {
            let _ = switch.send(&peer_id, BLOCKCHAIN_CHANNEL, &encode(status_request()));
        }
        for (peer_id, height) in requests {
            if !switch.send(&peer_id, BLOCKCHAIN_CHANNEL, &encode(block_request(height))) {
                lock(&self.inner).pool.cancel_request(&peer_id, height);
            }
        }
        for peer_id in ready {
            switch.stop_peer(&peer_id);
        }
        // Keep the poll loop awake while any peer is still ahead of us.
        let inner = lock(&self.inner);
        did_work |= inner.pool.max_peer_height() > inner.blocks.height();
        did_work
    }

    /// Decode one reactor message.
    ///
    /// Returns `false` when the bytes are not a `blockchain.Message`, a height
    /// is negative, a block's commit does not match the previous block, or the
    /// height was not requested. The caller stops that peer.
    pub fn handle(&self, switch: &Switch, peer_id: &str, _ch_id: u8, bytes: &[u8]) -> bool {
        let Ok(message) = Message::decode(bytes) else {
            return false;
        };
        let Some(sum) = message.sum else {
            return false;
        };
        let mut inner = lock(&self.inner);
        let outcome = match sum {
            blockchain::message::Sum::StatusRequest(_) => {
                let response = status_response(inner.blocks.height(), inner.blocks.base());
                Outcome::Reply(encode(response))
            }
            blockchain::message::Sum::StatusResponse(status) => {
                if status.height < 0 || status.base < 0 {
                    Outcome::Stop
                } else {
                    inner.pool.set_range(peer_id, status.base, status.height);
                    Outcome::Ok
                }
            }
            blockchain::message::Sum::BlockRequest(request) => {
                if request.height < 0 {
                    Outcome::Stop
                } else {
                    Outcome::Reply(encode(inner.block_answer(request.height)))
                }
            }
            blockchain::message::Sum::NoBlockResponse(missing) => {
                if missing.height < 0 {
                    Outcome::Stop
                } else {
                    inner.pool.take_no_block(peer_id, missing.height);
                    Outcome::Ok
                }
            }
            blockchain::message::Sum::BlockResponse(response) => {
                let Some(proto) = response.block else {
                    return false;
                };
                let Ok(block) = Block::try_from_proto(&proto) else {
                    return false;
                };
                if block.header.height < 0 {
                    return false;
                }
                inner.accept_block(peer_id, block)
            }
        };
        drop(inner);
        match outcome {
            Outcome::Ok => true,
            Outcome::Stop => false,
            Outcome::Reply(bytes) => {
                let _ = switch.send(peer_id, BLOCKCHAIN_CHANNEL, &bytes);
                true
            }
            Outcome::StopOther(other) => {
                if other != peer_id {
                    switch.stop_peer(&other);
                    true
                } else {
                    false
                }
            }
        }
    }
}

enum Outcome {
    Ok,
    Stop,
    Reply(Vec<u8>),
    /// A buffered block from this peer failed when it became the next height.
    StopOther(String),
}

impl<A: App, D: Db> Inner<A, D> {
    fn block_answer(&self, height: i64) -> blockchain::message::Sum {
        match self.blocks.load_block(height) {
            Some(block) => blockchain::message::Sum::BlockResponse(blockchain::BlockResponse {
                block: Some(block.to_proto()),
            }),
            None => {
                blockchain::message::Sum::NoBlockResponse(blockchain::NoBlockResponse { height })
            }
        }
    }

    fn accept_block(&mut self, peer_id: &str, block: Block) -> Outcome {
        let our_height = self.blocks.height();
        let Some(incoming) = self.pool.take_block(peer_id, our_height, block) else {
            return Outcome::Stop;
        };
        match incoming {
            Incoming::Later | Incoming::Duplicate => Outcome::Ok,
            Incoming::Next(block) => {
                let block = *block;
                let max_peer = self.pool.max_peer_height();
                // Leave the peer tip for consensus (Go stops at maxPeerHeight - 1).
                // With no peers, defer rather than apply — handoff still needs
                // that block's last_commit.
                if max_peer == 0 || block.header.height >= max_peer {
                    self.pool.defer_block(peer_id, block);
                    return Outcome::Ok;
                }
                if let Err(err) = self.apply_block(block) {
                    return Outcome::StopOther(reject(peer_id, err));
                }
                match self.apply_ready().into_iter().next() {
                    Some(bad_peer) => Outcome::StopOther(bad_peer),
                    None => Outcome::Ok,
                }
            }
        }
    }

    /// Apply buffered blocks that are now the next height.
    ///
    /// Stops at the peer tip. With no peers, does not drain a deferred tip —
    /// [`Reactor::ready_for_consensus`] still needs its `last_commit`.
    ///
    /// Returns the peer ids whose blocks failed the commit or `ApplyBlock` check.
    fn apply_ready(&mut self) -> Vec<String> {
        let mut stopped = Vec::new();
        loop {
            let next = self.blocks.height() + 1;
            let max_peer = self.pool.max_peer_height();
            if max_peer == 0 || next >= max_peer {
                break;
            }
            let Some(buffered) = self.pool.pop_next(next) else {
                break;
            };
            if let Err(err) = self.apply_block(buffered.block) {
                stopped.push(reject(&buffered.peer_id, err));
                break;
            }
        }
        stopped
    }

    /// Check the commit, apply, then save the block and the state.
    ///
    /// Nothing is written on failure. The caller drops the peer that sent the block.
    fn apply_block(&mut self, block: Block) -> Result<(), Error> {
        if !self.commit_matches(&block) {
            return Err(Error::BadCommit);
        }
        validate_block(&self.state, &block).map_err(Error::InvalidBlock)?;
        let parts = block
            .make_part_set(BLOCK_PART_SIZE_BYTES)
            .map_err(Error::PartSet)?;
        let hash = block
            .hash()
            .map(|hash| hash.as_bytes().to_vec())
            .ok_or(Error::MissingHash)?;
        let block_id = BlockId {
            hash,
            part_set_header: parts.header(),
        };
        let applied =
            apply_block(&self.state, &block_id, &block, &mut self.app).map_err(Error::Apply)?;
        let seen = Commit {
            height: block.header.height,
            round: 0,
            block_id: block_id.clone(),
            signatures: vec![CommitSig::absent()],
        };
        self.blocks
            .save_block(&block, &parts, &seen)
            .map_err(Error::Store)?;
        if let Some(index) = &self.tx_index {
            index
                .index_committed(&block, &applied.deliver_txs)
                .map_err(Error::TxIndex)?;
        }
        if let Some(events) = &self.events {
            events.on_commit(&block, &seen, &applied.deliver_txs);
        }
        self.states.save(&applied.state).map_err(Error::State)?;
        self.state = applied.state;
        Ok(())
    }

    /// Height 1 keeps the empty commit `validate_block` allows.
    ///
    /// Above the initial height, `last_commit.block_id` must be the previous
    /// block's id. That commit is what proves the previous block.
    fn commit_matches(&self, block: &Block) -> bool {
        if block.header.height <= self.state.initial_height {
            return true;
        }
        let Some(commit) = &block.last_commit else {
            return false;
        };
        let Some(meta) = self.blocks.load_block_meta(block.header.height - 1) else {
            return false;
        };
        commit.block_id == meta.block_id
    }
}

fn commit_for_switch<A: App, D: Db>(inner: &Inner<A, D>, height: i64) -> Option<Commit> {
    if let Some(seen) = inner.blocks.load_seen_commit(height) {
        if seen.signatures.iter().any(CommitSig::for_block) {
            return Some(seen);
        }
    }
    if let Some(commit) = inner.pool.buffered_last_commit(height + 1) {
        return Some(commit);
    }
    if let Some(commit) = inner
        .blocks
        .load_block(height + 1)
        .and_then(|block| block.last_commit)
    {
        return Some(commit);
    }
    inner.blocks.load_block_commit(height)
}

fn reject(peer_id: &str, err: Error) -> String {
    eld_tendermint_types::log_line(
        eld_tendermint_types::Level::Error,
        "blockchain",
        "fast sync rejected a block",
        &[("peer", peer_id), ("err", &err.to_string())],
    );
    peer_id.to_owned()
}

fn status_request() -> blockchain::message::Sum {
    blockchain::message::Sum::StatusRequest(blockchain::StatusRequest {})
}

fn status_response(height: i64, base: i64) -> blockchain::message::Sum {
    blockchain::message::Sum::StatusResponse(blockchain::StatusResponse { height, base })
}

fn block_request(height: i64) -> blockchain::message::Sum {
    blockchain::message::Sum::BlockRequest(blockchain::BlockRequest { height })
}

fn encode(sum: blockchain::message::Sum) -> Vec<u8> {
    Message { sum: Some(sum) }.encode_to_vec()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}
