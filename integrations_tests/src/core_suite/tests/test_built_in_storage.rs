//! Collections installed with `built_in_storage` keep their files in their own
//! stable memory: uploads never create a storage canister, the raw domain
//! serves the bytes straight from the collection, and the certified domain
//! redirects there without registering anything. A collection installed
//! without the setting keeps its storage canisters.
//!
//! Most checks call `http_request` and its streaming callback directly, which
//! keeps the instance on its deterministic tick loop. One goes through the
//! HTTP gateway to show it assembles a streamed body the same way.

use crate::client::core_nft::{
    __get_private_entry_test, burn_nft, cancel_private_content_upload, cancel_upload,
    finalize_private_content_upload, finalize_upload, get_collection_settings, get_upload_status,
    icrc3_get_blocks, icrc7_token_metadata, init_private_content_upload, init_upload, mint,
    set_readers, store_chunk, store_private_content_chunk, update_nft_metadata,
};
use crate::client::pocket::{execute_query, execute_update};
use crate::core_suite::setup::setup::TestEnv;
use crate::core_suite::setup::setup_core::upgrade_core_canister;
use crate::core_suite::setup::{
    built_in_permanent_test_setup, built_in_test_setup, claimlink_init_args_test_setup,
};
use crate::core_suite::tests::test_memory_layout::{Layout, PAGE};
use crate::utils::{raw_get, setup_http_client, storage_canister_for_path, tick_n_blocks};
use bity_ic_storage_canister_api::queries::http_request::{
    Args as HttpRequest, HttpStreamingResponse, StreamingCallbackHttpResponse, StreamingStrategy,
};
use bity_ic_storage_canister_api::types::storage::UploadState;
use bity_ic_types::BuildVersion;
use candid::{Nat, Principal};
use core_nft_api::cancel_private_content_upload::CancelPrivateContentUploadError;
use core_nft_api::finalize_private_content_upload::FinalizePrivateContentUploadError;
use core_nft_api::lifecycle::Args;
use core_nft_api::post_upgrade::UpgradeArgs;
use core_nft_api::store_private_content_chunk::StorePrivateContentChunkError;
use core_nft_common::types::management::burn_nft::BurnNftError;
use core_nft_common::types::management::finalize_upload::FinalizeUploadError;
use core_nft_common::types::management::get_collection_settings::CollectionSettings;
use core_nft_common::types::management::get_upload_status::GetUploadStatusError;
use core_nft_common::types::management::init_upload::InitUploadError;
use core_nft_common::types::management::mint::{NftPrivateRecordMint, NftPublicRecordMint};
use core_nft_common::types::management::store_chunk::StoreChunkError;
use core_nft_common::types::management::{
    cancel_upload, finalize_upload, init_upload, mint, store_chunk, update_nft_metadata,
};
use core_nft_common::{
    AccessRights, EncryptionMode, PrivateContentError, PrivateContentStatus, ReaderInfo,
};
use http_body_util::BodyExt;
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc3::blocks::GetBlocksRequest;
use pocket_ic::PocketIc;
use serde_bytes::ByteBuf;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;

const MIB: usize = 1024 * 1024;
/// The memory holding a built-in collection's chunks.
const CHUNKS_MEMORY: u8 = 6;
/// What a response or callback carries at most.
const SLICE: usize = 2 * MIB;
/// Large enough that a few dozen tokens fill a bucket.
const LARGE: usize = 200_000;

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u64 * 31 + seed as u64) % 251) as u8)
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&Sha256::digest(bytes));
    hash
}

/// Declares `bytes` at `path` and sends every chunk, without finalizing.
fn send_file(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    path: &str,
    bytes: &[u8],
    file_hash: Option<String>,
) {
    init_upload(
        pic,
        sender,
        collection,
        &init_upload::Args {
            file_path: path.to_string(),
            file_hash,
            file_size: bytes.len() as u64,
            chunk_size: None,
        },
    )
    .expect("init_upload");
    for (index, chunk) in bytes.chunks(MIB).enumerate() {
        store_chunk(
            pic,
            sender,
            collection,
            &store_chunk::Args {
                file_path: path.to_string(),
                chunk_id: Nat::from(index as u64),
                chunk_data: chunk.to_vec(),
            },
        )
        .expect("store_chunk");
    }
}

/// Uploads `bytes` to `path` with their hash and returns the URL finalize
/// hands back.
fn upload(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    path: &str,
    bytes: &[u8],
) -> String {
    send_file(
        pic,
        sender,
        collection,
        path,
        bytes,
        Some(sha256_hex(bytes)),
    );
    finalize_upload(
        pic,
        sender,
        collection,
        &finalize_upload::Args {
            file_path: path.to_string(),
        },
    )
    .expect("finalize_upload")
    .url
}

/// Declares a private file of `bytes` at `path`. Private content is AES
/// ciphertext, so its size has to be a multiple of 16.
fn init_private(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    path: &str,
    plaintext_hash: [u8; 32],
    bytes: &[u8],
) {
    init_private_content_upload(
        pic,
        sender,
        collection,
        &core_nft_api::init_private_content_upload::Args {
            token_id_opt: None,
            entry_name: None,
            plaintext_hash,
            file_hash: sha256(bytes),
            salt: vec![],
            readers: HashMap::new(),
            default_readers: HashMap::new(),
            storage_canister_id: collection,
            storage_path: path.to_string(),
            plaintext_size: bytes.len() as u64,
            expected_chunks: bytes.len().div_ceil(MIB),
            chunk_size: Some(MIB as u64),
            file_size: bytes.len() as u64,
            encryption_mode: EncryptionMode::AES256,
        },
    )
    .expect("init_private_content_upload");
}

fn store_private(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    path: &str,
    plaintext_hash: [u8; 32],
    bytes: &[u8],
) -> Result<(), StorePrivateContentChunkError> {
    for (index, chunk) in bytes.chunks(MIB).enumerate() {
        store_private_content_chunk(
            pic,
            sender,
            collection,
            &core_nft_api::store_private_content_chunk::Args {
                token_id_opt: None,
                entry_name: None,
                plaintext_hash,
                storage_path: path.to_string(),
                chunk_index: Nat::from(index as u64),
                chunk_data: ByteBuf::from(chunk.to_vec()),
            },
        )?;
    }
    Ok(())
}

fn finalize_private(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    path: &str,
    plaintext_hash: [u8; 32],
) -> Result<(), FinalizePrivateContentUploadError> {
    finalize_private_content_upload(
        pic,
        sender,
        collection,
        &core_nft_api::finalize_private_content_upload::Args {
            token_id_opt: None,
            entry_name: None,
            hash: plaintext_hash,
            storage_path: path.to_string(),
        },
    )
}

/// Uploads a private file of `bytes` at `path`, unminted.
fn upload_private(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    path: &str,
    plaintext_hash: [u8; 32],
    bytes: &[u8],
) {
    init_private(pic, sender, collection, path, plaintext_hash, bytes);
    store_private(pic, sender, collection, path, plaintext_hash, bytes)
        .expect("store_private_content_chunk");
    finalize_private(pic, sender, collection, path, plaintext_hash)
        .expect("finalize_private_content_upload");
}

/// Mints one token to `owner` carrying the given public and private entries.
fn mint_with_files(
    pic: &mut PocketIc,
    controller: Principal,
    collection: Principal,
    owner: Principal,
    public: &[(&str, &str)],
    private: &[(&str, [u8; 32])],
) -> Nat {
    let token_id = mint(
        pic,
        controller,
        collection,
        &mint::Args {
            mint_requests: vec![mint::MintRequest {
                token_owner: Account {
                    owner,
                    subaccount: None,
                },
                memo: None,
                metadata: vec![],
                public_content: (!public.is_empty()).then(|| NftPublicRecordMint {
                    entries: public
                        .iter()
                        .map(|(name, path)| (name.to_string(), path.to_string()))
                        .collect(),
                }),
                private_content: (!private.is_empty()).then(|| NftPrivateRecordMint {
                    default_readers: HashMap::new(),
                    entries: private
                        .iter()
                        .map(|(name, hash)| (name.to_string(), *hash))
                        .collect(),
                }),
            }],
        },
    )
    .expect("mint");
    pic.advance_time(Duration::from_secs(1));
    pic.tick();
    token_id
}

fn raw_request(collection: Principal, path: &str) -> HttpRequest {
    HttpRequest::get(path)
        .with_headers(vec![(
            "host".to_string(),
            format!("{}.raw.icp0.io", collection.to_text()),
        )])
        .build()
}

fn certified_request(path: &str) -> HttpRequest {
    HttpRequest::get(path).with_certificate_version(2).build()
}

fn certified_request_to(path: &str, host: &str) -> HttpRequest {
    HttpRequest::get(path)
        .with_headers(vec![("host".to_string(), host.to_string())])
        .with_certificate_version(2)
        .build()
}

fn with_range(collection: Principal, path: &str, range: &str) -> HttpRequest {
    HttpRequest::get(path)
        .with_headers(vec![
            (
                "host".to_string(),
                format!("{}.raw.icp0.io", collection.to_text()),
            ),
            ("range".to_string(), range.to_string()),
        ])
        .build()
}

fn http_query(
    pic: &PocketIc,
    collection: Principal,
    request: &HttpRequest,
) -> HttpStreamingResponse {
    execute_query(
        pic,
        Principal::anonymous(),
        collection,
        "http_request",
        request,
    )
}

/// The update call the certified domain is upgraded to. Its reply has no
/// streaming field, which decodes here as `None`.
fn http_update(
    pic: &PocketIc,
    collection: Principal,
    request: &HttpRequest,
) -> HttpStreamingResponse {
    execute_update(
        pic,
        Principal::anonymous(),
        collection,
        "http_request_update",
        request,
    )
}

fn header<'a>(response: &'a HttpStreamingResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Asserts a file response carries what a page embedding it needs, as a
/// storage canister's responses do.
fn assert_embeddable(response: &HttpStreamingResponse) {
    assert_eq!(
        header(response, "cross-origin-resource-policy"),
        Some("cross-origin")
    );
    assert!(
        header(response, "content-security-policy")
            .is_some_and(|csp| csp.contains("media-src 'self' blob: data:")),
        "no media-src in {:?}",
        header(response, "content-security-policy")
    );
}

/// A raw GET of `path`, its whole body read by following the streaming
/// callbacks, and how many callbacks that took.
fn read_raw(
    pic: &PocketIc,
    collection: Principal,
    path: &str,
) -> (HttpStreamingResponse, Vec<u8>, usize) {
    let response = http_query(pic, collection, &raw_request(collection, path));
    let mut body = response.body.to_vec();
    let mut token = match &response.streaming_strategy {
        Some(StreamingStrategy::Callback { token, .. }) => Some(token.clone()),
        None => None,
    };
    let mut callbacks = 0;
    while let Some(next) = token {
        let reply: StreamingCallbackHttpResponse = execute_query(
            pic,
            Principal::anonymous(),
            collection,
            "http_request_streaming_callback",
            &next,
        );
        callbacks += 1;
        assert!(callbacks < 100, "the stream never ends");
        body.extend_from_slice(&reply.body);
        token = reply.token;
    }
    (response, body, callbacks)
}

/// Asserts the raw domain serves exactly `bytes` at `path`.
fn assert_served(pic: &PocketIc, collection: Principal, path: &str, bytes: &[u8]) {
    let (response, body, _) = read_raw(pic, collection, path);
    assert_eq!(response.status_code, 200, "{path} is not served");
    assert_eq!(
        body.len(),
        bytes.len(),
        "{path} came back at the wrong length"
    );
    assert!(body == bytes, "{path} came back with other bytes");
}

/// How many chunks the collection holds, read from the header of its chunk
/// map in stable memory. Zero when the map was never created.
fn chunk_count(pic: &PocketIc, collection: Principal) -> u64 {
    let layout = Layout::read(pic, collection);
    let Some(first) = layout.buckets_of(CHUNKS_MEMORY).first().copied() else {
        return 0;
    };
    let stable = pic.get_stable_memory(collection);
    // Buckets start after the memory manager's one-page header.
    let start = (1 + first as u64 * layout.bucket_pages) as usize * PAGE;
    assert_eq!(
        &stable[start..start + 3],
        b"BTR",
        "memory 6 holds no chunk map"
    );
    u64::from_le_bytes(stable[start + 20..start + 28].try_into().unwrap())
}

fn storage_canisters(
    pic: &PocketIc,
    controller: Principal,
    collection: Principal,
) -> Vec<Principal> {
    execute_query(
        pic,
        controller,
        collection,
        "get_all_storage_subcanisters",
        &(),
    )
}

fn upload_status(
    pic: &PocketIc,
    controller: Principal,
    collection: Principal,
    path: &str,
) -> Result<UploadState, GetUploadStatusError> {
    get_upload_status(pic, controller, collection, &path.to_string())
}

fn upgrade(pic: &mut PocketIc, controller: Principal, collection: Principal) {
    // install_code is rate limited per canister.
    tick_n_blocks(pic, 100);
    upgrade_core_canister(
        pic,
        collection,
        Args::Upgrade(UpgradeArgs {
            version: BuildVersion::min(),
            commit_hash: "built-in storage".to_string(),
            vetkd_key_name: None,
            vetkd_context: None,
            base_url: None,
            storage_cycles: None,
        }),
        controller,
    );
    pic.advance_time(Duration::from_secs(1));
    tick_n_blocks(pic, 10);
}

#[test]
fn test_built_in_public_file_is_streamed_over_several_slices_on_raw() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let bytes = pattern(5 * MIB + MIB / 2, 1);
    let url = upload(pic, controller, collection, "docs/report.pdf", &bytes);
    assert_eq!(
        url,
        format!("http://{}.localhost:4943/docs/report.pdf", collection),
        "finalize hands back the collection's own URL"
    );
    assert_eq!(chunk_count(pic, collection), 6);

    let (response, body, callbacks) = read_raw(pic, collection, "/docs/report.pdf");
    assert_eq!(response.status_code, 200);
    assert_eq!(
        response.body.len(),
        SLICE,
        "the first reply carries one slice"
    );
    assert_eq!(callbacks, 2, "5.5 MiB is one reply and two callbacks");
    assert!(body == bytes, "the streamed body differs from the upload");
    assert_eq!(header(&response, "content-type"), Some("application/pdf"));
    assert_eq!(
        header(&response, "cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert_embeddable(&response);
    assert_eq!(header(&response, "content-length"), None);

    let (rt, http_gateway) = setup_http_client(pic);
    let response = raw_get(&rt, &http_gateway, collection, "/docs/report.pdf");
    assert_eq!(response.canister_response.status(), 200);
    let streamed = rt.block_on(async {
        response
            .canister_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec()
    });
    assert!(streamed == bytes, "the gateway assembled other bytes");
}

#[test]
fn test_built_in_upload_without_a_hash_is_accepted() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    // The gateway declares no hash for the files it encrypts on the way.
    let bytes = pattern(MIB + 32, 2);
    send_file(pic, controller, collection, "p/0123abcd", &bytes, None);
    finalize_upload(
        pic,
        controller,
        collection,
        &finalize_upload::Args {
            file_path: "p/0123abcd".to_string(),
        },
    )
    .expect("an upload without a hash finalizes on its size");

    let (response, _, _) = read_raw(pic, collection, "/p/0123abcd");
    assert_eq!(
        header(&response, "content-type"),
        Some("application/octet-stream")
    );
    assert_served(pic, collection, "/p/0123abcd", &bytes);
}

/// An empty file declares no chunks, so it is finalized straight from `Init`.
#[test]
fn test_built_in_empty_file_is_finalized_and_served() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let url = upload(pic, controller, collection, "notes/empty.txt", &[]);
    assert_eq!(
        url,
        format!("http://{}.localhost:4943/notes/empty.txt", collection)
    );
    assert!(matches!(
        upload_status(pic, controller, collection, "notes/empty.txt"),
        Ok(UploadState::Finalized)
    ));

    let (response, body, callbacks) = read_raw(pic, collection, "/notes/empty.txt");
    assert_eq!(response.status_code, 200);
    assert!(body.is_empty());
    assert_eq!(callbacks, 0);
    assert_eq!(header(&response, "content-type"), Some("text/plain"));
    assert_eq!(chunk_count(pic, collection), 0);
}

#[test]
fn test_built_in_range_request_is_answered_with_partial_content() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let bytes = pattern(3 * MIB + 100, 3);
    let total = bytes.len();
    upload(pic, controller, collection, "media/clip.mp4", &bytes);

    // Across the boundary between the first two chunks.
    let (start, end) = (MIB - 6, MIB + 24);
    let response = http_query(
        pic,
        collection,
        &with_range(
            collection,
            "/media/clip.mp4",
            &format!("bytes={start}-{end}"),
        ),
    );
    assert_eq!(response.status_code, 206);
    assert_eq!(
        header(&response, "content-range"),
        Some(format!("bytes {start}-{end}/{total}").as_str())
    );
    assert_eq!(header(&response, "content-length"), Some("31"));
    assert_eq!(response.body.to_vec(), bytes[start..=end].to_vec());
    assert!(response.streaming_strategy.is_none());
    assert_embeddable(&response);

    // An open range is cut to one slice.
    let response = http_query(
        pic,
        collection,
        &with_range(collection, "/media/clip.mp4", "bytes=1000-"),
    );
    assert_eq!(response.status_code, 206);
    let last = 1000 + SLICE - 1;
    assert_eq!(
        header(&response, "content-range"),
        Some(format!("bytes 1000-{last}/{total}").as_str())
    );
    assert_eq!(response.body.to_vec(), bytes[1000..=last].to_vec());
}

#[test]
fn test_built_in_certified_domain_redirects_to_raw_without_registering() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let bytes = pattern(10_000, 4);
    upload(pic, controller, collection, "img/logo.png", &bytes);

    let query = http_query(pic, collection, &certified_request("/img/logo.png"));
    assert_eq!(
        query.upgrade,
        Some(true),
        "an uncertified redirect from a query would be rejected"
    );

    // Test mode without a base_url renders a certified-domain URL, so the raw
    // host follows the request's: the local replica keeps its port, and a
    // mainnet host, or none, gets the mainnet raw domain.
    let id = collection.to_text();
    for (host, raw) in [
        (
            Some(format!("{id}.localhost:4943")),
            format!("http://{id}.raw.localhost:4943"),
        ),
        (
            Some(format!("{id}.icp0.io")),
            format!("https://{id}.raw.icp0.io"),
        ),
        (
            Some(format!("{id}.ic0.app")),
            format!("https://{id}.raw.icp0.io"),
        ),
        (None, format!("https://{id}.raw.icp0.io")),
    ] {
        let request = match &host {
            Some(host) => certified_request_to("/img/logo.png", host),
            None => certified_request("/img/logo.png"),
        };
        let update = http_update(pic, collection, &request);
        assert_eq!(update.status_code, 307, "{host:?}");
        assert_eq!(
            header(&update, "location"),
            Some(format!("{raw}/img/logo.png").as_str()),
            "{host:?}"
        );
    }

    // Had the redirect been registered, the router would answer the raw
    // domain with a redirect to itself. It still gets the bytes, before and
    // after an upgrade rebuilds the router from media_redirections.
    assert_served(pic, collection, "/img/logo.png", &bytes);
    upgrade(pic, controller, collection);
    assert_eq!(
        http_query(pic, collection, &certified_request("/img/logo.png")).upgrade,
        Some(true)
    );
    assert_served(pic, collection, "/img/logo.png", &bytes);
    assert_eq!(
        http_update(pic, collection, &certified_request("/img/logo.png")).status_code,
        307
    );
}

#[test]
fn test_built_in_hash_mismatch_is_refused_and_cancel_frees_the_chunks() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let bytes = pattern(2 * MIB + 10, 5);
    send_file(
        pic,
        controller,
        collection,
        "bad.bin",
        &bytes,
        Some(sha256_hex(b"other bytes")),
    );
    assert_eq!(chunk_count(pic, collection), 3);

    let result = finalize_upload(
        pic,
        controller,
        collection,
        &finalize_upload::Args {
            file_path: "bad.bin".to_string(),
        },
    );
    assert!(
        matches!(&result, Err(FinalizeUploadError::StorageCanisterError(message)) if message == "FileHashMismatch"),
        "expected FileHashMismatch, got {result:?}"
    );
    assert_eq!(
        http_query(pic, collection, &raw_request(collection, "/bad.bin")).status_code,
        404
    );
    assert!(matches!(
        upload_status(pic, controller, collection, "bad.bin"),
        Ok(UploadState::InProgress)
    ));

    cancel_upload(
        pic,
        controller,
        collection,
        &cancel_upload::Args {
            file_path: "bad.bin".to_string(),
        },
    )
    .expect("cancel_upload");
    assert_eq!(
        chunk_count(pic, collection),
        0,
        "cancel frees the staged chunks"
    );
    assert!(matches!(
        upload_status(pic, controller, collection, "bad.bin"),
        Err(GetUploadStatusError::UploadNotFound)
    ));

    // The path is free again.
    upload(pic, controller, collection, "bad.bin", &bytes);
    assert_served(pic, collection, "/bad.bin", &bytes);
    assert_eq!(chunk_count(pic, collection), 3);
}

#[test]
fn test_built_in_public_file_cannot_be_replaced() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let bytes = pattern(MIB + 5, 6);
    upload(pic, controller, collection, "cert.json", &bytes);

    for path in ["cert.json", "/cert.json"] {
        let result = init_upload(
            pic,
            controller,
            collection,
            &init_upload::Args {
                file_path: path.to_string(),
                file_hash: None,
                file_size: 10,
                chunk_size: None,
            },
        );
        assert!(
            matches!(result, Err(InitUploadError::FileAlreadyExists)),
            "{path}: expected FileAlreadyExists, got {result:?}"
        );
    }

    let result = store_chunk(
        pic,
        controller,
        collection,
        &store_chunk::Args {
            file_path: "cert.json".to_string(),
            chunk_id: Nat::from(0u64),
            chunk_data: vec![0; 10],
        },
    );
    assert!(
        matches!(result, Err(StoreChunkError::UploadAlreadyFinalized)),
        "got {result:?}"
    );

    let result = cancel_upload(
        pic,
        controller,
        collection,
        &cancel_upload::Args {
            file_path: "cert.json".to_string(),
        },
    );
    assert!(
        matches!(
            result,
            Err(cancel_upload::CancelUploadError::UploadAlreadyFinalized)
        ),
        "got {result:?}"
    );

    // Nor through the private calls under the same path.
    let ciphertext = pattern(32, 7);
    let result = init_private_content_upload(
        pic,
        controller,
        collection,
        &core_nft_api::init_private_content_upload::Args {
            token_id_opt: None,
            entry_name: None,
            plaintext_hash: sha256(b"plaintext"),
            file_hash: sha256(&ciphertext),
            salt: vec![],
            readers: HashMap::new(),
            default_readers: HashMap::new(),
            storage_canister_id: collection,
            storage_path: "cert.json".to_string(),
            plaintext_size: 32,
            expected_chunks: 1,
            chunk_size: None,
            file_size: 32,
            encryption_mode: EncryptionMode::AES256,
        },
    );
    assert!(
        matches!(result, Err(PrivateContentError::AlreadyExists)),
        "got {result:?}"
    );

    assert_served(pic, collection, "/cert.json", &bytes);
    assert_eq!(chunk_count(pic, collection), 2);
}

/// A browser removes dot segments and turns backslashes into slashes, and
/// the request path is percent-decoded once, so a file stored under such a
/// key could never be reached. It is refused at init instead.
#[test]
fn test_built_in_refuses_paths_a_request_cannot_reach() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    for path in [
        "a/./b.png",
        "a/../b.png",
        "a\\b.png",
        "x%41.png",
        "metrics",
        "a?b.png",
    ] {
        let result = init_upload(
            pic,
            controller,
            collection,
            &init_upload::Args {
                file_path: path.to_string(),
                file_hash: None,
                file_size: 10,
                chunk_size: None,
            },
        );
        assert!(
            matches!(&result, Err(InitUploadError::StorageCanisterError(message)) if message == "InvalidFilePath"),
            "{path:?}: expected InvalidFilePath, got {result:?}"
        );
        assert!(matches!(
            upload_status(pic, controller, collection, path),
            Err(GetUploadStatusError::UploadNotFound)
        ));
    }
}

#[test]
fn test_built_in_collection_never_creates_a_storage_canister() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    assert_eq!(
        get_collection_settings(pic, controller, collection, &()),
        CollectionSettings {
            permanent: false,
            built_in_storage: true,
        }
    );

    let public = pattern(MIB / 2, 8);
    upload(pic, controller, collection, "a.png", &public);
    let private = pattern(4096, 9);
    upload_private(
        pic,
        controller,
        collection,
        "p/a.bin",
        sha256(b"a"),
        &private,
    );

    assert_eq!(
        storage_canisters(pic, controller, collection),
        Vec::<Principal>::new()
    );
    assert_served(pic, collection, "/a.png", &public);
    assert_served(pic, collection, "/p/a.bin", &private);
}

#[test]
fn test_built_in_private_upload_and_reupload() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        nft_owner2,
        ..
    } = test_env;

    let path = "p/secret.bin";
    let plaintext_hash = sha256(b"the plaintext");
    let old = pattern(2 * MIB + MIB / 2, 10);
    upload_private(pic, controller, collection, path, plaintext_hash, &old);
    assert_eq!(chunk_count(pic, collection), 3);

    let (response, _, _) = read_raw(pic, collection, "/p/secret.bin");
    assert_eq!(
        header(&response, "cache-control"),
        Some("public, no-cache"),
        "a private file is re-encrypted in place, so it is not cached for good"
    );
    assert_served(pic, collection, "/p/secret.bin", &old);

    let token_id = mint_with_files(
        pic,
        controller,
        collection,
        controller,
        &[],
        &[("doc", plaintext_hash)],
    );

    // A new reader puts the entry into re-encryption.
    set_readers(
        pic,
        controller,
        collection,
        &core_nft_api::set_readers::Args {
            token_id: token_id.clone(),
            entry_name: "doc".to_string(),
            readers: HashMap::from([(
                nft_owner2,
                ReaderInfo {
                    rights: AccessRights::Read,
                    alias: None,
                },
            )]),
        },
    )
    .expect("set_readers");

    let new: Vec<u8> = old.iter().map(|byte| byte ^ 0x5a).collect();
    init_private_content_upload(
        pic,
        controller,
        collection,
        &core_nft_api::init_private_content_upload::Args {
            token_id_opt: Some(token_id.clone()),
            entry_name: Some("doc".to_string()),
            plaintext_hash,
            file_hash: sha256(&new),
            salt: vec![],
            readers: HashMap::new(),
            default_readers: HashMap::new(),
            storage_canister_id: collection,
            storage_path: path.to_string(),
            plaintext_size: old.len() as u64,
            expected_chunks: 3,
            chunk_size: Some(MIB as u64),
            file_size: new.len() as u64,
            encryption_mode: EncryptionMode::AES256,
        },
    )
    .expect("init the reupload");

    let store = |pic: &mut PocketIc, index: usize| {
        store_private_content_chunk(
            pic,
            controller,
            collection,
            &core_nft_api::store_private_content_chunk::Args {
                token_id_opt: Some(token_id.clone()),
                entry_name: Some("doc".to_string()),
                plaintext_hash,
                storage_path: path.to_string(),
                chunk_index: Nat::from(index as u64),
                chunk_data: ByteBuf::from(new.chunks(MIB).nth(index).unwrap().to_vec()),
            },
        )
        .expect("store a reupload chunk")
    };
    store(pic, 0);
    store(pic, 1);

    // The stored bytes keep serving while the new ones are staged beside them.
    assert_served(pic, collection, "/p/secret.bin", &old);
    assert_eq!(chunk_count(pic, collection), 5);

    store(pic, 2);
    finalize_private_content_upload(
        pic,
        controller,
        collection,
        &core_nft_api::finalize_private_content_upload::Args {
            token_id_opt: Some(token_id.clone()),
            entry_name: Some("doc".to_string()),
            hash: plaintext_hash,
            storage_path: path.to_string(),
        },
    )
    .expect("finalize the reupload");

    assert_served(pic, collection, "/p/secret.bin", &new);
    assert_eq!(chunk_count(pic, collection), 3, "the old chunks are freed");
    let entry = __get_private_entry_test(
        pic,
        controller,
        collection,
        &core_nft_api::__get_private_entry_test::Args {
            token_id,
            entry_name: "doc".to_string(),
        },
    )
    .expect("the entry");
    assert_eq!(entry.status, PrivateContentStatus::Active);
    assert_eq!(entry.storage_canister_id, collection);
    assert_eq!(
        storage_canisters(pic, controller, collection),
        Vec::<Principal>::new()
    );
}

/// Opens a reupload of the private entry `entry_name` of `token_id` with
/// `bytes` in 1 MiB chunks.
fn init_reupload(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    token_id: &Nat,
    entry_name: &str,
    path: &str,
    plaintext_hash: [u8; 32],
    bytes: &[u8],
) {
    init_private_content_upload(
        pic,
        sender,
        collection,
        &core_nft_api::init_private_content_upload::Args {
            token_id_opt: Some(token_id.clone()),
            entry_name: Some(entry_name.to_string()),
            plaintext_hash,
            file_hash: sha256(bytes),
            salt: vec![],
            readers: HashMap::new(),
            default_readers: HashMap::new(),
            storage_canister_id: collection,
            storage_path: path.to_string(),
            plaintext_size: bytes.len() as u64,
            expected_chunks: bytes.len().div_ceil(MIB),
            chunk_size: Some(MIB as u64),
            file_size: bytes.len() as u64,
            encryption_mode: EncryptionMode::AES256,
        },
    )
    .expect("init the reupload");
}

fn store_reupload_chunk(
    pic: &mut PocketIc,
    sender: Principal,
    collection: Principal,
    token_id: &Nat,
    entry_name: &str,
    path: &str,
    plaintext_hash: [u8; 32],
    bytes: &[u8],
    index: usize,
) {
    store_private_content_chunk(
        pic,
        sender,
        collection,
        &core_nft_api::store_private_content_chunk::Args {
            token_id_opt: Some(token_id.clone()),
            entry_name: Some(entry_name.to_string()),
            plaintext_hash,
            storage_path: path.to_string(),
            chunk_index: Nat::from(index as u64),
            chunk_data: ByteBuf::from(bytes.chunks(MIB).nth(index).unwrap().to_vec()),
        },
    )
    .expect("store a reupload chunk");
}

/// Starting a reupload again drops the chunks staged by the first attempt,
/// and they are deleted at once rather than at the next finalize or collection.
#[test]
fn test_built_in_restarted_reupload_frees_the_earlier_chunks() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        nft_owner2,
        ..
    } = test_env;

    let path = "p/restart.bin";
    let plaintext_hash = sha256(b"restarted");
    let old = pattern(2 * MIB + MIB / 2, 21);
    upload_private(pic, controller, collection, path, plaintext_hash, &old);
    let token_id = mint_with_files(
        pic,
        controller,
        collection,
        controller,
        &[],
        &[("doc", plaintext_hash)],
    );
    set_readers(
        pic,
        controller,
        collection,
        &core_nft_api::set_readers::Args {
            token_id: token_id.clone(),
            entry_name: "doc".to_string(),
            readers: HashMap::from([(
                nft_owner2,
                ReaderInfo {
                    rights: AccessRights::Read,
                    alias: None,
                },
            )]),
        },
    )
    .expect("set_readers");

    let abandoned: Vec<u8> = old.iter().map(|byte| byte ^ 0x33).collect();
    init_reupload(
        pic,
        controller,
        collection,
        &token_id,
        "doc",
        path,
        plaintext_hash,
        &abandoned,
    );
    for index in 0..2 {
        store_reupload_chunk(
            pic,
            controller,
            collection,
            &token_id,
            "doc",
            path,
            plaintext_hash,
            &abandoned,
            index,
        );
    }
    assert_eq!(chunk_count(pic, collection), 5);

    let new: Vec<u8> = old.iter().map(|byte| byte ^ 0x5a).collect();
    init_reupload(
        pic,
        controller,
        collection,
        &token_id,
        "doc",
        path,
        plaintext_hash,
        &new,
    );
    assert_eq!(
        chunk_count(pic, collection),
        3,
        "the first attempt's chunks are freed when the reupload starts again"
    );
    assert_served(pic, collection, "/p/restart.bin", &old);

    for index in 0..3 {
        store_reupload_chunk(
            pic,
            controller,
            collection,
            &token_id,
            "doc",
            path,
            plaintext_hash,
            &new,
            index,
        );
    }
    finalize_private_content_upload(
        pic,
        controller,
        collection,
        &core_nft_api::finalize_private_content_upload::Args {
            token_id_opt: Some(token_id.clone()),
            entry_name: Some("doc".to_string()),
            hash: plaintext_hash,
            storage_path: path.to_string(),
        },
    )
    .expect("finalize the reupload");
    assert_served(pic, collection, "/p/restart.bin", &new);
    assert_eq!(chunk_count(pic, collection), 3);
}

#[test]
fn test_built_in_normal_collection_burn_frees_the_private_chunks() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    let image = pattern(MIB + MIB / 2, 11);
    upload(pic, controller, collection, "art/image.png", &image);
    let plaintext_hash = sha256(b"burn me");
    let secret = pattern(2 * MIB, 12);
    upload_private(
        pic,
        controller,
        collection,
        "p/doc.bin",
        plaintext_hash,
        &secret,
    );
    // The private file was declared by the controller, so it is minted to it.
    let token_id = mint_with_files(
        pic,
        controller,
        collection,
        controller,
        &[("image", "art/image.png")],
        &[("doc", plaintext_hash)],
    );
    assert_served(pic, collection, "/art/image.png", &image);
    assert_served(pic, collection, "/p/doc.bin", &secret);
    assert_eq!(chunk_count(pic, collection), 4);

    burn_nft(pic, controller, collection, &token_id).expect("burn");

    assert_eq!(
        chunk_count(pic, collection),
        2,
        "the private chunks are freed"
    );
    assert_eq!(
        http_query(pic, collection, &raw_request(collection, "/p/doc.bin")).status_code,
        404
    );
    // Public files are not removed on burn.
    assert_served(pic, collection, "/art/image.png", &image);
}

#[test]
fn test_built_in_permanent_collection_keeps_its_files_and_refuses_burn() {
    let mut test_env: TestEnv = built_in_permanent_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        nft_owner1,
        ..
    } = test_env;

    let settings = CollectionSettings {
        permanent: true,
        built_in_storage: true,
    };
    assert_eq!(
        get_collection_settings(pic, controller, collection, &()),
        settings
    );

    let passport = pattern(MIB + 1, 13);
    upload(pic, controller, collection, "dpp/passport.json", &passport);
    let token_id = mint_with_files(
        pic,
        controller,
        collection,
        nft_owner1,
        &[("passport", "dpp/passport.json")],
        &[],
    );

    let result = burn_nft(pic, nft_owner1, collection, &token_id);
    assert!(
        matches!(result, Err(BurnNftError::CollectionIsPermanent)),
        "got {result:?}"
    );
    assert_served(pic, collection, "/dpp/passport.json", &passport);
    assert_eq!(chunk_count(pic, collection), 2);

    upgrade(pic, controller, collection);

    assert_eq!(
        get_collection_settings(pic, controller, collection, &()),
        settings
    );
    assert_served(pic, collection, "/dpp/passport.json", &passport);
    assert_eq!(
        storage_canisters(pic, controller, collection),
        Vec::<Principal>::new()
    );
}

#[test]
fn test_built_in_abandoned_upload_is_collected() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    init_upload(
        pic,
        controller,
        collection,
        &init_upload::Args {
            file_path: "late.bin".to_string(),
            file_hash: None,
            file_size: (2 * MIB) as u64,
            chunk_size: None,
        },
    )
    .expect("init_upload");
    store_chunk(
        pic,
        controller,
        collection,
        &store_chunk::Args {
            file_path: "late.bin".to_string(),
            chunk_id: Nat::from(0u64),
            chunk_data: pattern(MIB, 14),
        },
    )
    .expect("store_chunk");
    assert_eq!(chunk_count(pic, collection), 1);

    // The collector runs daily and takes uploads older than a day.
    for _ in 0..3 {
        pic.advance_time(Duration::from_secs(25 * 60 * 60));
        tick_n_blocks(pic, 5);
    }

    assert_eq!(chunk_count(pic, collection), 0);
    assert!(matches!(
        upload_status(pic, controller, collection, "late.bin"),
        Err(GetUploadStatusError::UploadNotFound)
    ));
}

/// A private chunk, finalize or cancel names the storage path it acts on. It
/// must be the entry's own, on storage canisters as in the built-in store, or
/// one entry's calls would reach another upload.
#[test]
fn test_private_calls_refuse_another_entrys_storage_path() {
    let setups: [(&str, fn() -> TestEnv); 2] = [
        ("storage canister", claimlink_init_args_test_setup),
        ("built-in", built_in_test_setup),
    ];
    for (kind, setup) in setups {
        let mut test_env = setup();
        let TestEnv {
            ref mut pic,
            collection_canister_id: collection,
            controller,
            ..
        } = test_env;

        let (hash_a, hash_b) = (sha256(b"a"), sha256(b"b"));
        let (bytes_a, bytes_b) = (pattern(64, 19), pattern(64, 20));
        init_private(pic, controller, collection, "p/a.bin", hash_a, &bytes_a);
        init_private(pic, controller, collection, "p/b.bin", hash_b, &bytes_b);

        let stored = store_private(pic, controller, collection, "p/b.bin", hash_a, &bytes_a);
        assert!(
            matches!(stored, Err(StorePrivateContentChunkError::NotFound)),
            "{kind}: a chunk for a was written to b's path: {stored:?}"
        );
        let finalized = finalize_private(pic, controller, collection, "p/b.bin", hash_a);
        assert!(
            matches!(finalized, Err(FinalizePrivateContentUploadError::NotFound)),
            "{kind}: a was finalized at b's path: {finalized:?}"
        );
        let cancelled = cancel_private_content_upload(
            pic,
            controller,
            collection,
            &core_nft_api::cancel_private_content_upload::Args {
                entry_hash: hash_a,
                storage_path: "p/b.bin".to_string(),
            },
        );
        assert!(
            matches!(
                cancelled,
                Err(CancelPrivateContentUploadError::InvalidFilePath)
            ),
            "{kind}: a was cancelled at b's path: {cancelled:?}"
        );

        // Both uploads are intact and finish at their own paths.
        for (path, hash, bytes) in [("p/a.bin", hash_a, &bytes_a), ("p/b.bin", hash_b, &bytes_b)] {
            store_private(pic, controller, collection, path, hash, bytes)
                .unwrap_or_else(|e| panic!("{kind}: {path}: {e:?}"));
            finalize_private(pic, controller, collection, path, hash)
                .unwrap_or_else(|e| panic!("{kind}: {path}: {e:?}"));
        }
    }
}

#[test]
fn test_normal_collection_still_uses_storage_canisters() {
    let mut test_env: TestEnv = claimlink_init_args_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        ..
    } = test_env;

    assert_eq!(
        get_collection_settings(pic, controller, collection, &()),
        CollectionSettings {
            permanent: false,
            built_in_storage: false,
        }
    );

    let bytes = pattern(MIB + 3, 15);
    let url = upload(pic, controller, collection, "docs/a.pdf", &bytes);
    assert_eq!(
        url,
        format!("http://{}.localhost:4943/docs/a.pdf", collection)
    );

    let canisters = storage_canisters(pic, controller, collection);
    assert_eq!(canisters.len(), 1, "the upload went to a storage canister");
    let holder = storage_canister_for_path(pic, controller, collection, "/docs/a.pdf");
    assert_eq!(holder, canisters[0]);
    assert_ne!(holder, collection);

    let layout = Layout::read(pic, collection);
    assert!(
        layout.buckets_of(CHUNKS_MEMORY).is_empty(),
        "a normal collection never touches the chunk memory"
    );
}

fn json_data(text: String) -> Vec<(String, ICRC3Value)> {
    vec![("JSON_DATA".to_string(), ICRC3Value::Text(text))]
}

fn certificate(n: u64, version: u64, size: usize) -> String {
    format!(
        r#"{{"title":"Certificate {n}","version":{version},"body":"{}"}}"#,
        "x".repeat(size)
    )
}

/// Mints tokens numbered `from..from + count`, each with `size` bytes of
/// metadata.
fn mint_large(
    pic: &mut PocketIc,
    controller: Principal,
    collection: Principal,
    owner: Principal,
    from: u64,
    count: u64,
) -> Vec<Nat> {
    (from..from + count)
        .map(|n| {
            let token_id = mint(
                pic,
                controller,
                collection,
                &mint::Args {
                    mint_requests: vec![mint::MintRequest {
                        token_owner: Account {
                            owner,
                            subaccount: None,
                        },
                        memo: None,
                        metadata: json_data(certificate(n, 1, LARGE)),
                        private_content: None,
                        public_content: None,
                    }],
                },
            )
            .expect("mint");
            pic.advance_time(Duration::from_secs(1));
            pic.tick();
            token_id
        })
        .collect()
}

/// Every block and every token's metadata, as text.
fn snapshot(
    pic: &PocketIc,
    controller: Principal,
    collection: Principal,
    token_ids: &[Nat],
) -> (Vec<String>, Vec<String>) {
    let length = icrc3_get_blocks(
        pic,
        controller,
        collection,
        &vec![GetBlocksRequest {
            start: Nat::from(0u64),
            length: Nat::from(0u64),
        }],
    )
    .log_length;
    let length: u64 = length.0.try_into().unwrap();
    let mut blocks = vec![];
    while (blocks.len() as u64) < length {
        let result = icrc3_get_blocks(
            pic,
            controller,
            collection,
            &vec![GetBlocksRequest {
                start: Nat::from(blocks.len() as u64),
                length: Nat::from(2u64),
            }],
        );
        assert!(!result.blocks.is_empty(), "no blocks from {}", blocks.len());
        blocks.extend(result.blocks.iter().map(|block| format!("{:?}", block)));
    }
    let mut metadata = vec![];
    for chunk in token_ids.chunks(4) {
        for entry in icrc7_token_metadata(pic, controller, collection, &chunk.to_vec()) {
            metadata.push(format!("{:?}", entry.expect("the token has metadata")));
        }
    }
    (blocks, metadata)
}

#[test]
fn test_built_in_files_block_log_and_metadata_grow_apart_across_upgrades() {
    let mut test_env: TestEnv = built_in_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id: collection,
        controller,
        nft_owner1,
        ..
    } = test_env;

    // Files pass one bucket of the chunk memory, metadata passes one of its
    // own, then the block log does, each claiming new buckets in turn.
    let first = pattern(5 * MIB, 16);
    let second = pattern(5 * MIB + 7, 17);
    upload(pic, controller, collection, "files/first.bin", &first);
    let mut token_ids = mint_large(pic, controller, collection, nft_owner1, 0, 45);
    upload(pic, controller, collection, "files/second.bin", &second);
    for (n, token_id) in (0u64..).zip(token_ids[..25].to_vec()) {
        update_nft_metadata(
            pic,
            controller,
            collection,
            &update_nft_metadata::Args {
                token_id,
                metadata: json_data(certificate(n, 2, LARGE)),
                memo: None,
            },
        )
        .expect("edit");
        pic.advance_time(Duration::from_secs(1));
        pic.tick();
    }

    let layout = Layout::read(pic, collection);
    assert_eq!(layout.problems(), Vec::<String>::new());
    assert!(
        layout.buckets_of(CHUNKS_MEMORY).len() >= 2,
        "the files stayed in one bucket: {layout:?}"
    );
    assert!(
        layout.buckets_of(5).len() >= 2,
        "metadata stayed in one bucket: {layout:?}"
    );
    assert!(
        layout.buckets_of(1).len() >= 2,
        "the block log stayed in one bucket: {layout:?}"
    );
    let before = snapshot(pic, controller, collection, &token_ids);
    assert_eq!(before.0.len(), 45 + 25);

    upgrade(pic, controller, collection);

    assert_eq!(
        Layout::read(pic, collection).problems(),
        Vec::<String>::new()
    );
    assert_eq!(snapshot(pic, controller, collection, &token_ids), before);
    assert_served(pic, collection, "/files/first.bin", &first);
    assert_served(pic, collection, "/files/second.bin", &second);

    // Growing on after the upgrade keeps every memory to its own buckets.
    let third = pattern(9 * MIB, 18);
    upload(pic, controller, collection, "files/third.bin", &third);
    token_ids.extend(mint_large(pic, controller, collection, nft_owner1, 45, 10));
    let layout = Layout::read(pic, collection);
    assert_eq!(layout.problems(), Vec::<String>::new());
    assert!(layout.buckets_of(CHUNKS_MEMORY).len() >= 3, "{layout:?}");
    let after = snapshot(pic, controller, collection, &token_ids);
    assert_eq!(after.0[..before.0.len()], before.0[..]);
    assert_eq!(after.1[..before.1.len()], before.1[..]);

    upgrade(pic, controller, collection);

    assert_eq!(
        Layout::read(pic, collection).problems(),
        Vec::<String>::new()
    );
    assert_eq!(snapshot(pic, controller, collection, &token_ids), after);
    assert_served(pic, collection, "/files/first.bin", &first);
    assert_served(pic, collection, "/files/second.bin", &second);
    assert_served(pic, collection, "/files/third.bin", &third);
    assert_eq!(chunk_count(pic, collection), 5 + 6 + 9);
}
