//! Built-in storage: a collection installed with `built_in_storage` keeps its
//! uploaded files in its own stable memory instead of storage sub-canisters.

pub mod serving;
pub mod store;

use crate::memory::{get_built_in_chunks_memory, VM};
use crate::state::mutate_state;
use std::cell::RefCell;
use std::time::Duration;
pub use store::{BuiltInStore, Chunks, FileKind};

thread_local! {
    static CHUNKS: RefCell<Chunks<VM>> = RefCell::new(Chunks::init(get_built_in_chunks_memory()));
}

pub fn with_chunks<R>(f: impl FnOnce(&Chunks<VM>) -> R) -> R {
    CHUNKS.with_borrow(f)
}

pub fn with_chunks_mut<R>(f: impl FnOnce(&mut Chunks<VM>) -> R) -> R {
    CHUNKS.with_borrow_mut(f)
}

/// Instructions one message may spend deleting freed chunks. Each delete
/// rewrites a node of the chunk map, so a large file costs billions; the rest
/// of the queue waits for the next call rather than trapping this one.
const RELEASE_BUDGET: u64 = 8_000_000_000;

/// Deletes queued chunks within [RELEASE_BUDGET]. Returns whether the queue
/// is empty.
pub fn release_queued() -> bool {
    mutate_state(|state| {
        if !state.data.built_in_store.has_queued_release() {
            return true;
        }
        with_chunks_mut(|chunks| {
            state.data.built_in_store.release(chunks, || {
                ic_cdk::api::instruction_counter() < RELEASE_BUDGET
            })
        })
    })
}

/// Deletes what it can of the queue now and leaves the rest to the job.
pub fn release_now_or_later() {
    if !release_queued() {
        start_release_job();
    }
}

/// Drains the release queue over as many messages as it takes. Started after
/// every install and upgrade, so chunks freed before an upgrade are not
/// forgotten.
pub fn start_release_job() {
    ic_cdk_timers::set_timer(Duration::ZERO, async {
        if !release_queued() {
            start_release_job();
        }
    });
}
