use crate::client::core_nft::{
    finalize_private_content_upload, init_private_content_upload, store_private_content_chunk,
};
use crate::core_suite::setup::legacy_storage_test_setup;
use crate::core_suite::setup::setup::TestEnv;
use crate::core_suite::setup::setup_core::upgrade_core_canister;
use crate::utils::{setup_http_client, tick_n_blocks};
use bity_ic_types::BuildVersion;
use bytes::Bytes;
use candid::Nat;
use core_nft_api::lifecycle::Args;
use core_nft_api::post_upgrade::UpgradeArgs;
use core_nft_common::EncryptionMode;
use http::Request;
use ic_http_gateway::HttpGatewayRequestArgs;
use serde_bytes::ByteBuf;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;

// A file uploaded by a previous-generation wasm and still served after an
// upgrade is checked in `test_upgrade_storage_canister`, which already builds
// that collection.

/// Private content uploaded without a leading slash must still be served, and
/// must survive an upgrade.
///
/// Two separate defects, both on this path. `finalize_private_content_upload`
/// registered the redirect under the raw `storage_path`, but the asset router
/// keys on the exact string and `HttpRequest::get_path` always leads with a
/// slash, so `private.bin` could never match a request for `/private.bin`. And
/// it never wrote `media_redirections`, the only thing `post_upgrade` rebuilds
/// the router from, so even a correctly keyed redirect died at the next upgrade.
///
/// Both defects are in the redirect to a storage sub-canister, so this runs on
/// a storage-canister collection. A built-in collection registers no redirect.
///
/// A path the collection has never heard of must answer 404 on the same
/// gateway. It used to `trap("Failed to serve asset")`, which the boundary node
/// surfaces as a 503. That is indistinguishable from the canister being down,
/// so a typo in a metadata URL looked like an outage.
#[test]
fn test_private_content_is_served_and_survives_upgrade() {
    let mut test_env: TestEnv = legacy_storage_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    let content = b"0123456789abcdef".to_vec();
    let hash_bytes = Sha256::digest(&content);
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&hash_bytes);

    // Deliberately no leading slash: this is what the router used to be keyed by.
    let storage_path = "private_no_leading_slash.bin".to_string();

    init_private_content_upload(
        pic,
        controller,
        collection_canister_id,
        &core_nft_api::init_private_content_upload::Args {
            token_id_opt: None,
            entry_name: None,
            plaintext_hash: hash,
            file_hash: hash,
            salt: vec![],
            readers: HashMap::new(),
            default_readers: HashMap::new(),
            storage_canister_id: collection_canister_id,
            storage_path: storage_path.clone(),
            plaintext_size: content.len() as u64,
            expected_chunks: 1,
            chunk_size: Some(content.len() as u64),
            file_size: content.len() as u64,
            encryption_mode: EncryptionMode::AES256,
        },
    )
    .expect("init_private_content_upload failed");

    store_private_content_chunk(
        pic,
        controller,
        collection_canister_id,
        &core_nft_api::store_private_content_chunk::Args {
            token_id_opt: None,
            entry_name: None,
            storage_path: storage_path.clone(),
            plaintext_hash: hash,
            chunk_index: Nat::from(0u64),
            chunk_data: ByteBuf::from(content.clone()),
        },
    )
    .expect("store_private_content_chunk failed");

    finalize_private_content_upload(
        pic,
        controller,
        collection_canister_id,
        &core_nft_api::finalize_private_content_upload::Args {
            token_id_opt: None,
            entry_name: None,
            hash,
            storage_path: storage_path.clone(),
        },
    )
    .expect("finalize_private_content_upload failed");

    let (rt, http_gateway) = setup_http_client(pic);
    let get = |path: &str| {
        let uri = path.to_string();
        rt.block_on(async {
            http_gateway
                .request(HttpGatewayRequestArgs {
                    canister_id: collection_canister_id,
                    canister_request: Request::builder()
                        .uri(uri.as_str())
                        .body(Bytes::new())
                        .unwrap(),
                })
                .send()
                .await
        })
    };

    assert_eq!(
        get("/there-is-no-such-file.png").canister_response.status(),
        404,
        "an unknown path must 404, not trap"
    );

    let response = get("/private_no_leading_slash.bin");
    assert_eq!(
        response.canister_response.status(),
        307,
        "a private upload keyed without a leading slash must still be reachable"
    );

    upgrade_core_canister(
        pic,
        collection_canister_id,
        Args::Upgrade(UpgradeArgs {
            version: BuildVersion::min(),
            commit_hash: "private content survives".to_string(),
            vetkd_key_name: None,
            vetkd_context: None,
            base_url: None,
            storage_cycles: None,
        }),
        controller,
    );
    pic.advance_time(Duration::from_secs(1));
    tick_n_blocks(pic, 30);

    assert_eq!(
        get("/private_no_leading_slash.bin")
            .canister_response
            .status(),
        307,
        "the private redirect must survive an upgrade"
    );
}
