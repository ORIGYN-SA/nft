//! The upload calls on a collection with built-in storage. They take the same
//! arguments and answer with the same errors as the sub-canister path, but
//! the bytes go to the collection's own stable memory and nothing is awaited,
//! so each call applies in full or not at all.
//!
//! The content systems keep their usual entries, with the collection itself
//! as the storage canister, so minting, appending and the upload queries work
//! unchanged. Their `received_chunks` get an empty marker per chunk: the bytes
//! are in stable memory already.

use crate::built_in_storage::store::{
    self, BeginError, ChunkError, FileKind, FinalizeError, NewUpload,
};
use crate::built_in_storage::{release_now_or_later, with_chunks, with_chunks_mut};
use crate::state::{mutate_state, read_state, InternalFilestorageData};
use crate::utils::{normalize_media_path, render_media_url_from_state};
use bity_ic_storage_canister_api::types::storage::UploadState;
use candid::{Nat, Principal};
use core_nft_api::{
    cancel_private_content_upload::CancelPrivateContentUploadError,
    finalize_private_content_upload::FinalizePrivateContentUploadError,
    init_private_content_upload, store_private_content_chunk::StorePrivateContentChunkError,
};
use core_nft_common::types::management::{
    cancel_upload, finalize_upload, init_upload, store_chunk,
};
use core_nft_common::{PrivateContentError, PrivateContentStatus, Sha256Hash};

/// Whether an upload's bytes are kept by this collection rather than a
/// storage sub-canister.
pub fn is_built_in(storage_canister_id: Principal) -> bool {
    storage_canister_id == ic_cdk::api::canister_self()
}

/// The name a storage canister gives the same refusal, so callers see the
/// text they already know.
fn begin_error_text(error: &BeginError) -> String {
    match error {
        BeginError::InvalidPath => "InvalidFilePath",
        BeginError::InvalidChunkSize => "InvalidChunkSize",
        BeginError::TooManyChunks => "TooManyChunks",
        BeginError::AlreadyExists => "FileAlreadyExists",
        BeginError::FileTooLarge | BeginError::CollectionFull => "NotEnoughStorage",
        BeginError::NotFound => "FileNotFound",
        BeginError::WriteOnce => "FileIsWriteOnce",
        BeginError::SizeMismatch => "FileSizeMismatch",
    }
    .to_string()
}

fn finalize_error_text(error: &FinalizeError) -> String {
    match error {
        FinalizeError::NotStaged => "UploadNotStarted",
        FinalizeError::Incomplete => "IncompleteUpload",
        FinalizeError::SizeMismatch => "FileSizeMismatch",
        FinalizeError::HashMismatch => "FileHashMismatch",
    }
    .to_string()
}

/// The content systems refused a step the store had just accepted. They
/// track the same upload, so this is a broken invariant; trapping rolls the
/// store's write back with it.
fn bookkeeping_diverged(step: &str, error: impl std::fmt::Debug) -> ! {
    ic_cdk::trap(&format!(
        "built-in upload bookkeeping refused {step}: {error:?}"
    ))
}

// Public uploads

pub fn init_upload(data: init_upload::Args) -> init_upload::Response {
    let init_error = |error: BeginError| match error {
        BeginError::FileTooLarge | BeginError::CollectionFull => {
            init_upload::InitUploadError::ContentTooLarge
        }
        BeginError::AlreadyExists => init_upload::InitUploadError::FileAlreadyExists,
        other => init_upload::InitUploadError::StorageCanisterError(begin_error_text(&other)),
    };

    let expected_chunks =
        store::expected_chunks(data.file_size, data.chunk_size).map_err(init_error)?;
    let now = ic_cdk::api::time();
    let this = ic_cdk::api::canister_self();

    mutate_state(|state| {
        state
            .data
            .built_in_store
            .begin_upload(
                &data.file_path,
                NewUpload {
                    file_size: data.file_size,
                    expected_chunks,
                    hash: data.file_hash.clone(),
                    kind: FileKind::Public,
                },
                now,
            )
            .map_err(init_error)?;

        if let Err(error) = state.data.public_content_system.init_upload_register(
            data.file_path.clone(),
            this,
            data.file_path.clone(),
            expected_chunks as usize,
            data.file_size,
            now,
        ) {
            state.data.built_in_store.discard_staged(&data.file_path);
            return Err(error);
        }

        state.internal_filestorage.insert(
            data.file_path.clone(),
            InternalFilestorageData {
                init_timestamp: now,
                state: UploadState::InProgress,
                canister: this,
                path: data.file_path.clone(),
            },
        );
        Ok(init_upload::InitUploadResp {})
    })
}

pub fn store_chunk(data: store_chunk::Args) -> store_chunk::Response {
    let store_chunk::Args {
        file_path,
        chunk_id,
        chunk_data,
    } = data;
    let index =
        u32::try_from(&chunk_id.0).map_err(|_| store_chunk::StoreChunkError::InvalidChunkId)?;

    mutate_state(|state| {
        with_chunks_mut(|chunks| {
            state
                .data
                .built_in_store
                .store_chunk(chunks, &file_path, index, chunk_data)
        })
        .map_err(|error| match error {
            ChunkError::NotStaged => store_chunk::StoreChunkError::UploadNotInitialized,
            ChunkError::InvalidIndex => store_chunk::StoreChunkError::InvalidChunkId,
            ChunkError::AlreadyStored | ChunkError::ChunkTooLarge | ChunkError::ExceedsFileSize => {
                store_chunk::StoreChunkError::InvalidChunkData
            }
        })?;

        if let Err(error) =
            state
                .data
                .public_content_system
                .upload_chunk_register(&file_path, chunk_id, Vec::new())
        {
            bookkeeping_diverged("a public chunk", error);
        }
        Ok(store_chunk::StoreChunkResp {})
    })
}

/// Finalizes a public upload. The URL handed back is the collection's own,
/// in the shape a sub-canister upload gets, and no redirect is registered:
/// a redirect from the collection to itself would loop.
pub fn finalize_upload(
    data: finalize_upload::Args,
    media_path: String,
    init_timestamp: u64,
) -> finalize_upload::Response {
    mutate_state(|state| {
        with_chunks(|chunks| state.data.built_in_store.finalize(chunks, &data.file_path)).map_err(
            |error| match error {
                FinalizeError::NotStaged => finalize_upload::FinalizeUploadError::UploadNotStarted,
                FinalizeError::Incomplete => finalize_upload::FinalizeUploadError::IncompleteUpload,
                other => finalize_upload::FinalizeUploadError::StorageCanisterError(
                    finalize_error_text(&other),
                ),
            },
        )?;

        if let Err(error) = state
            .data
            .public_content_system
            .finalize_built_in_register(&data.file_path)
        {
            bookkeeping_diverged("a public finalize", error);
        }

        match state.internal_filestorage.map.get_mut(&data.file_path) {
            Some(entry) => entry.state = UploadState::Finalized,
            None => state.internal_filestorage.insert(
                data.file_path.clone(),
                InternalFilestorageData {
                    init_timestamp,
                    state: UploadState::Finalized,
                    canister: ic_cdk::api::canister_self(),
                    path: media_path.clone(),
                },
            ),
        }
        Ok(())
    })?;

    let url = read_state(|state| {
        render_media_url_from_state(
            state,
            ic_cdk::api::canister_self(),
            &normalize_media_path(&media_path),
        )
    });
    Ok(finalize_upload::FinalizeUploadResp { url })
}

pub fn cancel_upload(data: cancel_upload::Args, key_to_remove: String) -> cancel_upload::Response {
    mutate_state(|state| {
        state.data.built_in_store.discard_staged(&data.file_path);
        let _ = state
            .data
            .public_content_system
            .cancel_upload_register(&key_to_remove);
        state.internal_filestorage.remove(&data.file_path);
    });
    release_now_or_later();
    Ok(cancel_upload::CancelUploadResp {})
}

// Private uploads

fn private_begin_error(error: BeginError) -> PrivateContentError {
    match error {
        BeginError::FileTooLarge | BeginError::CollectionFull => {
            PrivateContentError::ContentTooLarge
        }
        BeginError::AlreadyExists => PrivateContentError::AlreadyExists,
        BeginError::NotFound => PrivateContentError::NotFound,
        other => PrivateContentError::StorageError(begin_error_text(&other)),
    }
}

/// A private upload's chunk size is only advisory, since it declares its
/// chunk count itself, but one a storage canister would refuse is refused.
fn check_private_chunk_size(
    args: &init_private_content_upload::Args,
) -> Result<(), PrivateContentError> {
    if let Some(chunk_size) = args.chunk_size {
        store::expected_chunks(args.file_size, Some(chunk_size)).map_err(private_begin_error)?;
    }
    Ok(())
}

pub fn init_private_upload(
    args: init_private_content_upload::Args,
) -> init_private_content_upload::Response {
    check_private_chunk_size(&args)?;
    let now = ic_cdk::api::time();
    let this = ic_cdk::api::canister_self();
    let caller = ic_cdk::api::msg_caller();

    mutate_state(|state| {
        state
            .data
            .built_in_store
            .begin_upload(
                &args.storage_path,
                NewUpload {
                    file_size: args.file_size,
                    expected_chunks: args.expected_chunks as u64,
                    hash: Some(hex::encode(args.file_hash)),
                    kind: FileKind::Private,
                },
                now,
            )
            .map_err(private_begin_error)?;

        let registered = state.data.private_content_system.init_upload_register(
            args.plaintext_hash,
            args.salt.clone(),
            caller,
            args.readers.clone(),
            this,
            args.storage_path.clone(),
            args.encryption_mode,
            args.plaintext_size,
            args.expected_chunks,
            args.file_size,
            &args.default_readers,
        );
        if registered.is_err() {
            state.data.built_in_store.discard_staged(&args.storage_path);
        }
        registered
    })
}

/// Opens the re-encryption of a built-in private entry. The new bytes are
/// staged apart, and the stored ones keep serving until finalize.
pub fn init_private_reupload(
    token_id: &Nat,
    entry_name: &str,
    args: &init_private_content_upload::Args,
) -> init_private_content_upload::Response {
    check_private_chunk_size(args)?;
    let now = ic_cdk::api::time();
    let this = ic_cdk::api::canister_self();

    mutate_state(|state| {
        state
            .data
            .built_in_store
            .begin_reupload(
                &args.storage_path,
                args.file_size,
                args.expected_chunks as u64,
                Some(hex::encode(args.file_hash)),
                now,
            )
            .map_err(private_begin_error)?;

        if let Err(error) = state.data.private_content_system.init_reencryption_store(
            token_id,
            entry_name,
            args.expected_chunks,
            this,
            args.storage_path.clone(),
        ) {
            bookkeeping_diverged("a reupload", error);
        }
        Ok(())
    })
}

/// Stores one chunk of a private upload or reupload. `entry_path` is the
/// entry's own storage path: a chunk naming another path is refused rather
/// than written into whatever upload that path belongs to.
pub fn store_private_chunk(
    token_and_entry: Option<(&Nat, &str)>,
    plaintext_hash: &Sha256Hash,
    requested_path: &str,
    entry_path: &str,
    chunk_index: usize,
    chunk_data: Vec<u8>,
) -> Result<(), StorePrivateContentChunkError> {
    if store::storage_key(requested_path) != store::storage_key(entry_path) {
        return Err(StorePrivateContentChunkError::NotFound);
    }
    let index =
        u32::try_from(chunk_index).map_err(|_| StorePrivateContentChunkError::InvalidChunk)?;

    mutate_state(|state| {
        with_chunks_mut(|chunks| {
            state
                .data
                .built_in_store
                .store_chunk(chunks, entry_path, index, chunk_data)
        })
        .map_err(|error| match error {
            ChunkError::NotStaged => StorePrivateContentChunkError::StorageCanisterError(
                "UploadNotInitialized".to_string(),
            ),
            ChunkError::ChunkTooLarge => StorePrivateContentChunkError::ContentTooLarge,
            ChunkError::InvalidIndex | ChunkError::AlreadyStored | ChunkError::ExceedsFileSize => {
                StorePrivateContentChunkError::InvalidChunk
            }
        })?;

        let system = &mut state.data.private_content_system;
        let recorded = match token_and_entry {
            Some((token_id, entry_name)) => {
                system.reupload_chunk_register(token_id, entry_name, chunk_index, Vec::new())
            }
            None => system.upload_chunk_register(plaintext_hash, chunk_index, Vec::new()),
        };
        if let Err(error) = recorded {
            bookkeeping_diverged("a private chunk", error);
        }
        Ok(())
    })
}

/// Finalizes a private upload or reupload. A reupload swaps the new bytes in
/// and frees the old ones. As for public files, no redirect is registered.
pub fn finalize_private(
    token_and_entry: Option<(&Nat, &str)>,
    hash: &Sha256Hash,
    requested_path: &str,
    entry_path: &str,
) -> Result<(), FinalizePrivateContentUploadError> {
    if store::storage_key(requested_path) != store::storage_key(entry_path) {
        return Err(FinalizePrivateContentUploadError::NotFound);
    }

    mutate_state(|state| {
        with_chunks(|chunks| state.data.built_in_store.finalize(chunks, entry_path)).map_err(
            |error| match error {
                FinalizeError::NotStaged => FinalizePrivateContentUploadError::NotFound,
                FinalizeError::Incomplete => FinalizePrivateContentUploadError::IncompleteUpload,
                other => FinalizePrivateContentUploadError::StorageCanisterError(
                    finalize_error_text(&other),
                ),
            },
        )?;

        let system = &mut state.data.private_content_system;
        let closed = match token_and_entry {
            Some((token_id, entry_name)) => {
                system.finalize_built_in_reupload_register(token_id, entry_name)
            }
            None => system.finalize_built_in_upload_register(hash),
        };
        if let Err(error) = closed {
            bookkeeping_diverged("a private finalize", error);
        }
        Ok::<(), FinalizePrivateContentUploadError>(())
    })?;

    release_now_or_later();
    Ok(())
}

/// Cancels a private upload that has not been finalized and frees its chunks.
pub fn cancel_private(
    entry_hash: &Sha256Hash,
    requested_path: &str,
) -> Result<(), CancelPrivateContentUploadError> {
    mutate_state(|state| {
        let entry = state
            .data
            .private_content_system
            .temp_file_cache
            .get(entry_hash)
            .ok_or(CancelPrivateContentUploadError::UploadNotInitialized)?;
        if store::storage_key(requested_path) != store::storage_key(&entry.storage_path) {
            return Err(CancelPrivateContentUploadError::InvalidFilePath);
        }
        if entry.status != PrivateContentStatus::PendingUpload {
            return Err(CancelPrivateContentUploadError::UploadAlreadyFinalized);
        }
        let path = entry.storage_path.clone();
        state.data.built_in_store.discard_staged(&path);
        let _ = state.data.private_content_system.cancel_upload(entry_hash);
        Ok(())
    })?;

    release_now_or_later();
    Ok(())
}
