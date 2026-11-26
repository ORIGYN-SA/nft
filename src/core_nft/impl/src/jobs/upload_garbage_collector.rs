use std::time::Duration;

use bity_ic_canister_time::{run_interval, DAY_IN_MS};
use bity_ic_storage_canister_api::cancel_upload;
use bity_ic_storage_canister_c2c::cancel_upload;
use tracing::{debug, info};

use crate::built_in_storage::release_now_or_later;
use crate::state::{mutate_state, read_state, RuntimeState};
use candid::Principal;

pub fn start_job() {
    run_interval(
        Duration::from_millis(DAY_IN_MS),
        upload_garbage_collector_job,
    );
}

fn upload_garbage_collector_job() {
    ic_cdk::futures::spawn(upload_garbage_collector());
}

async fn upload_garbage_collector() {
    let now = ic_cdk::api::time();
    let stale_threshold = DAY_IN_MS * 1_000_000;
    let this = ic_cdk::api::canister_self();

    mutate_state(|state| collect_built_in_uploads(state, this, now, stale_threshold));
    release_now_or_later();

    // Collect stale public uploads
    let stale_public_uploads = read_state(|state| {
        state
            .data
            .public_content_system
            .temp_file_cache
            .iter()
            .filter(|(_, entry)| entry.storage_canister_id != this)
            .filter_map(|(key, entry)| {
                if let Some(pending) = &entry.pending_upload {
                    if pending.timestamp_ns + stale_threshold < now {
                        return Some((
                            entry.storage_canister_id.clone(),
                            entry.storage_path.clone(),
                            key.clone(),
                        ));
                    }
                }
                None
            })
            .collect::<Vec<_>>()
    });

    // Cancel and remove stale public uploads
    for (canister, storage_path, key) in stale_public_uploads {
        let result = cancel_upload(
            canister,
            cancel_upload::Args {
                file_path: storage_path.clone(),
            },
        )
        .await;

        match result {
            Ok(_) => {
                debug!(
                    "Successfully canceled public upload for file {}",
                    storage_path
                );
            }
            Err(err) => {
                info!(
                    "Failed to cancel public upload for file {}: {:?}",
                    storage_path, err
                );
            }
        }

        mutate_state(|state| {
            state
                .data
                .public_content_system
                .temp_file_cache
                .remove(&key);
            // init_upload also records the path here; without this the path
            // stays blocked (FileAlreadyExists) forever after collection.
            state.internal_filestorage.remove(&key);
        });
    }

    // Collect stale private uploads
    let stale_private_uploads = read_state(|state| {
        state
            .data
            .private_content_system
            .temp_file_cache
            .iter()
            .filter(|(_, entry)| entry.storage_canister_id != this)
            .filter_map(|(key, entry)| {
                if let Some(pending) = &entry.pending_upload {
                    if pending.timestamp_ns + stale_threshold < now {
                        return Some((
                            entry.storage_canister_id.clone(),
                            entry.storage_path.clone(),
                            key.clone(),
                        ));
                    }
                }
                None
            })
            .collect::<Vec<_>>()
    });

    // Cancel and remove stale private uploads
    for (canister, storage_path, key) in stale_private_uploads {
        let result = cancel_upload(
            canister,
            cancel_upload::Args {
                file_path: storage_path.clone(),
            },
        )
        .await;

        match result {
            Ok(_) => {
                debug!(
                    "Successfully canceled private upload for file {}",
                    storage_path
                );
            }
            Err(err) => {
                info!(
                    "Failed to cancel private upload for file {}: {:?}",
                    storage_path, err
                );
            }
        }

        mutate_state(|state| {
            state
                .data
                .private_content_system
                .temp_file_cache
                .remove(&key);
        });
    }
}

/// Drops the stale uploads this collection holds in its own memory and queues
/// their chunks for deletion. Nothing to call, so it happens in one step.
///
/// Reuploads are swept too: the sub-canister path never tracks them, but here
/// their staged chunks would otherwise stay forever. The entry keeps its
/// re-encryption status, so the owner can start again.
fn collect_built_in_uploads(state: &mut RuntimeState, this: Principal, now: u64, ttl: u64) {
    let is_stale = |timestamp_ns: u64| timestamp_ns + ttl < now;

    let public: Vec<String> = state
        .data
        .public_content_system
        .temp_file_cache
        .iter()
        .filter(|(_, entry)| entry.storage_canister_id == this)
        .filter(|(_, entry)| {
            entry
                .pending_upload
                .as_ref()
                .is_some_and(|pending| is_stale(pending.timestamp_ns))
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in public {
        if let Some(entry) = state
            .data
            .public_content_system
            .temp_file_cache
            .remove(&key)
        {
            state
                .data
                .built_in_store
                .discard_staged(&entry.storage_path);
        }
        state.internal_filestorage.remove(&key);
        debug!("Collected stale built-in public upload {}", key);
    }

    let private: Vec<_> = state
        .data
        .private_content_system
        .temp_file_cache
        .iter()
        .filter(|(_, entry)| entry.storage_canister_id == this)
        .filter(|(_, entry)| {
            entry
                .pending_upload
                .as_ref()
                .is_some_and(|pending| is_stale(pending.timestamp_ns))
        })
        .map(|(key, _)| *key)
        .collect();
    for key in private {
        if let Some(entry) = state
            .data
            .private_content_system
            .temp_file_cache
            .remove(&key)
        {
            state
                .data
                .built_in_store
                .discard_staged(&entry.storage_path);
            debug!(
                "Collected stale built-in private upload {}",
                entry.storage_path
            );
        }
    }

    for record in state.data.private_content_system.nft_private.values_mut() {
        for entry in record.entries.values_mut() {
            let stale = entry.storage_canister_id == this
                && entry
                    .pending_upload
                    .as_ref()
                    .is_some_and(|pending| is_stale(pending.timestamp_ns));
            if stale {
                entry.pending_upload = None;
                state
                    .data
                    .built_in_store
                    .discard_staged(&entry.storage_path);
                debug!("Collected stale built-in reupload {}", entry.storage_path);
            }
        }
    }

    // Anything still staged past the threshold has no upload left to finish it.
    for path in state.data.built_in_store.stale_staged(now, ttl) {
        state.data.built_in_store.discard_staged(&path);
        info!("Collected orphaned built-in upload {}", path);
    }
}
