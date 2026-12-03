use crate::client::core_nft::{
    __get_public_entry_test, append_file, cancel_upload, finalize_upload, get_upload_status,
    grant_permission, icrc7_collection_metadata, init_upload, mint, revoke_permission,
    store_chunk, update_collection_metadata, update_nft_metadata,
};
use crate::utils::create_default_icrc97_metadata;

use candid::{CandidType, Encode, Nat, Principal};
use core_nft_common::types::permissions::Permission;
use icrc_ledger_types::icrc1::account::Account;

use bity_ic_storage_canister_api::types::storage::UploadState;
use core_nft_common::types::management::{
    append_file, append_file::AppendFileRequest, cancel_upload, finalize_upload, grant_permission,
    init_upload, mint, mint::MintRequest, mint::NftPublicRecordMint, revoke_permission,
    store_chunk, update_collection_metadata, update_nft_metadata,
};
use sha2::{Digest, Sha256};

use crate::core_suite::setup::setup::TestEnv;
use crate::core_suite::setup::{default_test_setup, legacy_storage_test_setup};
use crate::utils::{
    free_storage_bytes, raw_get, setup_http_client, storage_canister_for_path, upload_bytes,
    upload_metadata, TEST_MODE_STORAGE_CEILING_BYTES,
};
use bytes::Bytes;
use core_nft_common::types::sub_canister::INITIAL_CYCLES_BALANCE_TEST_MODE;
use core_nft_common::types::value_custom::CustomValue;
use core_nft_common::types::MAX_CONTENT_SIZE;
use http::Request;
use http_body_util::BodyExt;
use ic_http_gateway::HttpGatewayRequestArgs;
use icrc_ledger_types::icrc::generic_value::ICRC3Value as Value;
use flate2::write::GzEncoder;
use flate2::Compression;
use pocket_ic::common::rest::BlobCompression;
use pocket_ic::{PocketIc, RejectResponse};
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::str::FromStr;

const MIB: usize = 1024 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Asserts a call was turned away by the guard of `permission`. Matching the
/// guard's message, rather than any reject, keeps an argument the canister
/// could not decode from passing for a refusal.
fn assert_refused_by_guard(result: Result<Vec<u8>, RejectResponse>, method: &str, permission: &str) {
    match result {
        Ok(_) => panic!("{method} must be refused without the {permission} permission"),
        Err(reject) => assert!(
            reject
                .reject_message
                .contains(&format!("does not have {permission} permission")),
            "{method} must be refused by the {permission} guard, got: {}",
            reject.reject_message
        ),
    }
}

fn assert_update_refused<A: CandidType>(
    pic: &PocketIc,
    sender: Principal,
    collection_canister_id: Principal,
    method: &str,
    args: &A,
    permission: &str,
) {
    let result = pic.update_call(
        collection_canister_id,
        sender,
        method,
        candid::encode_one(args).unwrap(),
    );
    assert_refused_by_guard(result, method, permission);
}

/// A path that holds a finalized file cannot be declared again, a chunk sent
/// twice is refused without spoiling the upload, and an upload with a chunk
/// missing does not finalize.
#[test]
fn test_upload_refuses_duplicates_and_missing_chunks() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    // A second upload to a finalized path.
    let duplicate_path = "/duplicate.bin";
    upload_bytes(
        pic,
        controller,
        collection_canister_id,
        &vec![1u8; 1024],
        duplicate_path,
    )
    .expect("first upload failed");

    let again = init_upload(
        pic,
        controller,
        collection_canister_id,
        &(init_upload::Args {
            file_path: duplicate_path.to_string(),
            file_hash: Some("dummy_hash".to_string()),
            file_size: 1024,
            chunk_size: None,
        }),
    );
    assert!(
        matches!(again, Err(init_upload::InitUploadError::FileAlreadyExists)),
        "a duplicate upload must be refused, got {again:?}"
    );

    // The same chunk twice.
    let chunk_path = "/duplicate_chunk.bin";
    let data = vec![2u8; 1024];
    init_upload(
        pic,
        controller,
        collection_canister_id,
        &(init_upload::Args {
            file_path: chunk_path.to_string(),
            file_hash: Some(sha256_hex(&data)),
            file_size: data.len() as u64,
            chunk_size: None,
        }),
    )
    .expect("init_upload failed");

    let chunk = store_chunk::Args {
        file_path: chunk_path.to_string(),
        chunk_id: Nat::from(0u64),
        chunk_data: data,
    };
    store_chunk(pic, controller, collection_canister_id, &chunk).expect("store_chunk failed");
    let duplicate_chunk = store_chunk(pic, controller, collection_canister_id, &chunk);
    assert!(
        duplicate_chunk.is_err(),
        "a chunk stored twice must be refused, got {duplicate_chunk:?}"
    );

    finalize_upload(
        pic,
        controller,
        collection_canister_id,
        &(finalize_upload::Args {
            file_path: chunk_path.to_string(),
        }),
    )
    .expect("the upload must still finalize after the refused duplicate chunk");

    // A missing chunk: one byte over a chunk makes two, and only the first is sent.
    let missing_path = "/missing_chunk.bin";
    let data = vec![3u8; MIB + 1];
    init_upload(
        pic,
        controller,
        collection_canister_id,
        &(init_upload::Args {
            file_path: missing_path.to_string(),
            file_hash: Some(sha256_hex(&data)),
            file_size: data.len() as u64,
            chunk_size: None,
        }),
    )
    .expect("init_upload failed");

    store_chunk(
        pic,
        controller,
        collection_canister_id,
        &(store_chunk::Args {
            file_path: missing_path.to_string(),
            chunk_id: Nat::from(0u64),
            chunk_data: data[..MIB].to_vec(),
        }),
    )
    .expect("store_chunk failed");

    let finalize = finalize_upload(
        pic,
        controller,
        collection_canister_id,
        &(finalize_upload::Args {
            file_path: missing_path.to_string(),
        }),
    );
    assert!(
        matches!(
            finalize,
            Err(core_nft_common::types::management::finalize_upload::FinalizeUploadError::IncompleteUpload)
        ),
        "an upload with a missing chunk must not finalize, got {finalize:?}"
    );
}

#[test]
fn test_get_upload_status_and_all_uploads() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    let status_before = get_upload_status(
        pic,
        controller,
        collection_canister_id,
        &"/status_0.bin".to_string(),
    );
    assert!(
        matches!(
            status_before,
            Err(core_nft_common::types::management::get_upload_status::GetUploadStatusError::UploadNotFound)
        ),
        "Should return error for non-existent upload"
    );

    for i in 0..3u8 {
        upload_bytes(
            pic,
            controller,
            collection_canister_id,
            &vec![i; 1024],
            &format!("/status_{i}.bin"),
        )
        .expect("Upload failed");
    }

    let status_after_upload = get_upload_status(
        pic,
        controller,
        collection_canister_id,
        &"/status_0.bin".to_string(),
    );
    assert!(
        matches!(status_after_upload, Ok(UploadState::Finalized)),
        "Should return Finalized state"
    );

    // Listed before any upload that is only declared: those are listed too.
    let all_uploads: core_nft_common::types::management::get_all_uploads::Response =
        crate::client::pocket::unwrap_response(pic.query_call(
            collection_canister_id,
            controller,
            "get_all_uploads",
            Encode!(&(), &()).unwrap(),
        ));
    let all_uploads = all_uploads.unwrap();
    assert_eq!(all_uploads.len(), 3, "Should return all 3 uploads");
    assert!(
        all_uploads
            .values()
            .all(|state| matches!(state, UploadState::Finalized)),
        "every listed upload is finalized: {all_uploads:?}"
    );

    let first_page: core_nft_common::types::management::get_all_uploads::Response =
        crate::client::pocket::unwrap_response(pic.query_call(
            collection_canister_id,
            controller,
            "get_all_uploads",
            Encode!(&Some(Nat::from(0u64)), &Some(Nat::from(2u64))).unwrap(),
        ));
    assert_eq!(
        first_page.unwrap().len(),
        2,
        "Should return 2 uploads for first page"
    );

    let second_page: core_nft_common::types::management::get_all_uploads::Response =
        crate::client::pocket::unwrap_response(pic.query_call(
            collection_canister_id,
            controller,
            "get_all_uploads",
            Encode!(&Some(Nat::from(2u64)), &Some(Nat::from(2u64))).unwrap(),
        ));
    assert_eq!(
        second_page.unwrap().len(),
        1,
        "Should return 1 upload for second page"
    );

    // An upload that is only declared reports Init.
    let init_path = "/status_init.bin";
    let init_upload_resp = init_upload(
        pic,
        controller,
        collection_canister_id,
        &(init_upload::Args {
            file_path: init_path.to_string(),
            file_hash: Some("dummy_hash".to_string()),
            file_size: 1024,
            chunk_size: None,
        }),
    );
    assert!(init_upload_resp.is_ok(), "Init upload should succeed");

    let status_after_init = get_upload_status(
        pic,
        controller,
        collection_canister_id,
        &init_path.to_string(),
    );
    assert!(
        matches!(status_after_init, Ok(UploadState::Init)),
        "Should return Init state"
    );
}

#[test]
fn test_update_collection_metadata_custom() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    // Every field at once. Done first: its empty `collection_metadata` would
    // otherwise replace the custom fields checked below.
    let result = update_collection_metadata(
        pic,
        controller,
        collection_canister_id,
        &(update_collection_metadata::Args {
            description: Some("Test Description".to_string()),
            symbol: Some("TEST".to_string()),
            name: Some("Test Collection".to_string()),
            logo: Some("https://google.com/test.png".to_string()),
            supply_cap: Some(Nat::from(1000u64)),
            max_query_batch_size: Some(Nat::from(100u64)),
            max_update_batch_size: Some(Nat::from(50u64)),
            max_take_value: Some(Nat::from(200u64)),
            default_take_value: Some(Nat::from(20u64)),
            max_memo_size: Some(Nat::from(32u64)),
            atomic_batch_transfers: Some(true),
            tx_window: Some(Nat::from(3600u64)),
            permitted_drift: Some(Nat::from(60u64)),
            max_canister_storage_threshold: Some(Nat::from(0u64)),
            collection_metadata: Some(HashMap::new()),
        }),
    );
    assert!(
        result.is_ok(),
        "Should update collection metadata successfully"
    );

    let mut custom_metadata = HashMap::new();
    custom_metadata.insert(
        "custom:field1".to_string(),
        CustomValue(Value::Text("value1".to_string())),
    );
    custom_metadata.insert(
        "custom:field2".to_string(),
        CustomValue(Value::Nat(Nat::from(42u64))),
    );

    // Test updating collection metadata with custom fields
    let result = update_collection_metadata(
        pic,
        controller,
        collection_canister_id,
        &(update_collection_metadata::Args {
            description: None,
            symbol: None,
            name: None,
            logo: None,
            supply_cap: None,
            max_query_batch_size: None,
            max_update_batch_size: None,
            max_take_value: None,
            default_take_value: None,
            max_memo_size: None,
            atomic_batch_transfers: None,
            tx_window: None,
            permitted_drift: None,
            max_canister_storage_threshold: None,
            collection_metadata: Some(custom_metadata),
        }),
    );
    assert!(
        result.is_ok(),
        "Should update collection metadata successfully"
    );

    // Retrieve and verify custom metadata
    let metadata = icrc7_collection_metadata(pic, controller, collection_canister_id, &());

    assert!(metadata
        .iter()
        .any(|(key, value)| key == "custom:field1"
            && matches!(value, Value::Text(s) if s == "value1")));
    assert!(metadata.iter().any(|(key, value)| key == "custom:field2"
        && matches!(value, Value::Nat(n) if n == &Nat::from(42u64))));

    // Now test validation (rejecting protected keys in custom metadata)
    let mut invalid_metadata = HashMap::new();
    invalid_metadata.insert(
        "icrc7:symbol".to_string(),
        CustomValue(Value::Text("BAD".to_string())),
    );

    let invalid_result = update_collection_metadata(
        pic,
        controller,
        collection_canister_id,
        &(update_collection_metadata::Args {
            description: None,
            symbol: None,
            name: None,
            logo: None,
            supply_cap: None,
            max_query_batch_size: None,
            max_update_batch_size: None,
            max_take_value: None,
            default_take_value: None,
            max_memo_size: None,
            atomic_batch_transfers: None,
            tx_window: None,
            permitted_drift: None,
            max_canister_storage_threshold: None,
            collection_metadata: Some(invalid_metadata),
        }),
    );

    assert!(
        matches!(
            invalid_result,
            Err(core_nft_common::types::management::update_collection_metadata::UpdateCollectionMetadataError::InvalidMetadataKey(_))
        ),
        "Should fail when trying to update with a protected key"
    );
}

/// Each permission is granted, used, and revoked, and after the revoke the
/// same principal is refused by that permission's guard.
#[test]
fn test_permissions_add_and_remove_one_by_one() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let test_principal = nft_owner1;

    let grant_result = grant_permission(
        pic,
        controller,
        collection_canister_id,
        &(grant_permission::Args {
            principal: test_principal,
            permission: Permission::Minting,
        }),
    );
    assert!(
        grant_result.is_ok(),
        "Should grant minting permission successfully"
    );

    // Verify minting works after permission
    let metadata_json = json!({
        "description": "Test after minting permission",
        "name": "test_after_minting",
        "attributes": [{"trait_type": "test", "value": "after"}]
    });
    let metadata_url =
        upload_metadata(pic, controller, collection_canister_id, metadata_json).unwrap();

    let mint_args = mint::Args {
        mint_requests: vec![MintRequest {
            token_owner: Account {
                owner: test_principal,
                subaccount: None,
            },
            memo: None,
            metadata: create_default_icrc97_metadata(metadata_url),
            private_content: None,
            public_content: None,
        }],
    };
    let mint_result_after = mint(pic, test_principal, collection_canister_id, &mint_args);
    assert!(
        mint_result_after.is_ok(),
        "Minting should work after permission is granted"
    );
    let token_id = mint_result_after.unwrap();

    // Revoke minting permission
    let revoke_result = revoke_permission(
        pic,
        controller,
        collection_canister_id,
        &(revoke_permission::Args {
            principal: test_principal,
            permission: Permission::Minting,
        }),
    );
    assert!(
        revoke_result.is_ok(),
        "Should revoke minting permission successfully"
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "mint",
        &mint_args,
        "minting",
    );

    let grant_result = grant_permission(
        pic,
        controller,
        collection_canister_id,
        &(grant_permission::Args {
            principal: test_principal,
            permission: Permission::UpdateMetadata,
        }),
    );
    assert!(
        grant_result.is_ok(),
        "Should grant UpdateMetadata permission successfully"
    );

    // Verify metadata update works after permission
    let update_metadata_json = json!({
        "description": "Authorized update attempt",
        "name": "authorized_update",
        "attributes": [{"trait_type": "authorized", "value": "should_work"}]
    });
    let update_metadata_url = upload_metadata(
        pic,
        controller,
        collection_canister_id,
        update_metadata_json,
    )
    .unwrap();

    let update_args = update_nft_metadata::Args {
        token_id: token_id.clone(),
        metadata: create_default_icrc97_metadata(update_metadata_url),
        memo: None,
    };
    let update_result_after =
        update_nft_metadata(pic, test_principal, collection_canister_id, &update_args);
    assert!(
        update_result_after.is_ok(),
        "Metadata update should work after permission is granted"
    );

    // Revoke UpdateMetadata permission
    let revoke_result = revoke_permission(
        pic,
        controller,
        collection_canister_id,
        &(revoke_permission::Args {
            principal: test_principal,
            permission: Permission::UpdateMetadata,
        }),
    );
    assert!(
        revoke_result.is_ok(),
        "Should revoke UpdateMetadata permission successfully"
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "update_nft_metadata",
        &update_args,
        "update metadata",
    );

    let grant_result = grant_permission(
        pic,
        controller,
        collection_canister_id,
        &(grant_permission::Args {
            principal: test_principal,
            permission: Permission::UpdateUploads,
        }),
    );
    assert!(
        grant_result.is_ok(),
        "Should grant UpdateUploads permission successfully"
    );

    let upload_path = "/test_permissions.png".to_string();
    let init_result_after = init_upload(
        pic,
        test_principal,
        collection_canister_id,
        &(init_upload::Args {
            file_path: upload_path.clone(),
            file_hash: Some("dummy_hash".to_string()),
            file_size: 1024,
            chunk_size: None,
        }),
    );
    assert!(
        init_result_after.is_ok(),
        "Upload should work after permission is granted"
    );

    let revoke_result = revoke_permission(
        pic,
        controller,
        collection_canister_id,
        &(revoke_permission::Args {
            principal: test_principal,
            permission: Permission::UpdateUploads,
        }),
    );
    assert!(
        revoke_result.is_ok(),
        "Should revoke UpdateUploads permission successfully"
    );
    // Every step of an upload is refused, on a new path and on the one
    // declared above.
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "init_upload",
        &init_upload::Args {
            file_path: "/test_permissions_2.png".to_string(),
            file_hash: Some("dummy_hash".to_string()),
            file_size: 1024,
            chunk_size: None,
        },
        "update uploads",
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "store_chunk",
        &store_chunk::Args {
            file_path: upload_path.clone(),
            chunk_id: Nat::from(0u64),
            chunk_data: vec![0; 1024],
        },
        "update uploads",
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "finalize_upload",
        &finalize_upload::Args {
            file_path: upload_path.clone(),
        },
        "update uploads",
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "cancel_upload",
        &cancel_upload::Args {
            file_path: upload_path.clone(),
        },
        "update uploads",
    );

    let grant_result = grant_permission(
        pic,
        controller,
        collection_canister_id,
        &(grant_permission::Args {
            principal: test_principal,
            permission: Permission::ReadUploads,
        }),
    );
    assert!(
        grant_result.is_ok(),
        "Should grant ReadUploads permission successfully"
    );

    let status_result_after =
        get_upload_status(pic, test_principal, collection_canister_id, &upload_path);
    assert!(
        status_result_after.is_ok(),
        "Get upload status should work after permission is granted"
    );

    let revoke_result = revoke_permission(
        pic,
        controller,
        collection_canister_id,
        &(revoke_permission::Args {
            principal: test_principal,
            permission: Permission::ReadUploads,
        }),
    );
    assert!(
        revoke_result.is_ok(),
        "Should revoke ReadUploads permission successfully"
    );
    assert_refused_by_guard(
        pic.query_call(
            collection_canister_id,
            test_principal,
            "get_upload_status",
            candid::encode_one(&upload_path).unwrap(),
        ),
        "get_upload_status",
        "read uploads",
    );

    let grant_result = grant_permission(
        pic,
        controller,
        collection_canister_id,
        &(grant_permission::Args {
            principal: test_principal,
            permission: Permission::UpdateCollectionMetadata,
        }),
    );
    assert!(
        grant_result.is_ok(),
        "Should grant UpdateCollectionMetadata permission successfully"
    );

    let collection_update_args = update_collection_metadata::Args {
        description: Some("Authorized collection update".to_string()),
        symbol: None,
        name: None,
        logo: None,
        supply_cap: None,
        max_query_batch_size: None,
        max_update_batch_size: None,
        max_take_value: None,
        default_take_value: None,
        max_memo_size: None,
        atomic_batch_transfers: None,
        tx_window: None,
        permitted_drift: None,
        max_canister_storage_threshold: None,
        collection_metadata: None,
    };
    let collection_update_result_after = update_collection_metadata(
        pic,
        test_principal,
        collection_canister_id,
        &collection_update_args,
    );
    assert!(
        collection_update_result_after.is_ok(),
        "Collection metadata update should work after permission is granted"
    );

    let revoke_result = revoke_permission(
        pic,
        controller,
        collection_canister_id,
        &(revoke_permission::Args {
            principal: test_principal,
            permission: Permission::UpdateCollectionMetadata,
        }),
    );
    assert!(
        revoke_result.is_ok(),
        "Should revoke UpdateCollectionMetadata permission successfully"
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "update_collection_metadata",
        &collection_update_args,
        "update collection metadata",
    );

    let grant_result = grant_permission(
        pic,
        controller,
        collection_canister_id,
        &(grant_permission::Args {
            principal: test_principal,
            permission: Permission::ManageAuthorities,
        }),
    );
    assert!(
        grant_result.is_ok(),
        "Should grant ManageAuthorities permission successfully"
    );

    let permission_result_after = grant_permission(
        pic,
        test_principal,
        collection_canister_id,
        &(grant_permission::Args {
            principal: nft_owner2,
            permission: Permission::Minting,
        }),
    );
    assert!(
        permission_result_after.is_ok(),
        "Permission management should work after permission is granted"
    );

    let revoke_result = revoke_permission(
        pic,
        controller,
        collection_canister_id,
        &(revoke_permission::Args {
            principal: test_principal,
            permission: Permission::ManageAuthorities,
        }),
    );
    assert!(
        revoke_result.is_ok(),
        "Should revoke ManageAuthorities permission successfully"
    );
    assert_update_refused(
        pic,
        test_principal,
        collection_canister_id,
        "grant_permission",
        &grant_permission::Args {
            principal: nft_owner2,
            permission: Permission::UpdateMetadata,
        },
        "manage authorities",
    );
}

/// An uploaded file becomes a token's public entry either by `append_file` on
/// a token minted without one or directly at mint, and a mint naming a file
/// that was never uploaded is refused.
///
/// Each path uploads its own file: a file already attached to a token is
/// found by a different lookup than one fresh from the upload cache.
#[test]
fn test_public_content_by_append_and_at_mint() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        ..
    } = test_env;

    let append_path = "/test_append.bin";
    let mint_path = "/test_mint_public.bin";
    for (i, path) in [append_path, mint_path].into_iter().enumerate() {
        upload_bytes(
            pic,
            controller,
            collection_canister_id,
            &vec![i as u8; 1024],
            path,
        )
        .expect("Upload failed");
    }

    // append_file, by a principal granted minting and metadata rights.
    for permission in [Permission::Minting, Permission::UpdateMetadata] {
        let result = grant_permission(
            pic,
            controller,
            collection_canister_id,
            &(grant_permission::Args {
                principal: nft_owner1,
                permission,
            }),
        );
        assert!(result.is_ok(), "Should succeed with authorized principal");
    }

    let mint_result = mint(
        pic,
        nft_owner1,
        collection_canister_id,
        &(mint::Args {
            mint_requests: vec![MintRequest {
                token_owner: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                memo: None,
                metadata: vec![],
                private_content: None,
                public_content: None,
            }],
        }),
    );
    assert!(mint_result.is_ok());
    let token_id = mint_result.unwrap();

    let mut entries = HashMap::new();
    entries.insert("test_entry".to_string(), append_path.to_string());

    let append_result = append_file(
        pic,
        nft_owner1,
        collection_canister_id,
        &(append_file::Args {
            append_file_requests: vec![AppendFileRequest {
                token_id: token_id.clone(),
                public_content: Some(
                    core_nft_common::types::management::append_file::NftPublicRecordAppend {
                        entries,
                    },
                ),
            }],
        }),
    );
    assert!(append_result.is_ok(), "Append file should succeed");

    let get_public_result = __get_public_entry_test(
        pic,
        controller,
        collection_canister_id,
        &core_nft_api::queries::public_content::__get_public_entry_test::Args {
            token_id,
            entry_name: "test_entry".to_string(),
        },
    );
    assert!(
        get_public_result.is_ok(),
        "Query public entry should succeed"
    );
    assert_eq!(get_public_result.unwrap().hash, append_path.to_string());

    // Public content attached at mint.
    let mut entries = HashMap::new();
    entries.insert("main".to_string(), mint_path.to_string());

    let mint_result = mint(
        pic,
        controller,
        collection_canister_id,
        &(mint::Args {
            mint_requests: vec![MintRequest {
                token_owner: Account {
                    owner: controller,
                    subaccount: None,
                },
                memo: None,
                metadata: vec![],
                private_content: None,
                public_content: Some(NftPublicRecordMint { entries }),
            }],
        }),
    );
    assert!(
        mint_result.is_ok(),
        "mint with public content failed: {mint_result:?}"
    );
    let token_id = mint_result.unwrap();

    let get_public_result = __get_public_entry_test(
        pic,
        controller,
        collection_canister_id,
        &core_nft_api::queries::public_content::__get_public_entry_test::Args {
            token_id,
            entry_name: "main".to_string(),
        },
    );
    assert!(
        get_public_result.is_ok(),
        "public entry should exist after mint: {get_public_result:?}"
    );
    assert_eq!(get_public_result.unwrap().hash, mint_path.to_string());

    // A file that was never uploaded.
    let mut entries = HashMap::new();
    entries.insert("main".to_string(), "/never_uploaded.png".to_string());

    let mint_result = mint(
        pic,
        controller,
        collection_canister_id,
        &(mint::Args {
            mint_requests: vec![MintRequest {
                token_owner: Account {
                    owner: controller,
                    subaccount: None,
                },
                memo: None,
                metadata: vec![],
                private_content: None,
                public_content: Some(NftPublicRecordMint { entries }),
            }],
        }),
    );
    assert!(
        mint_result.is_err(),
        "mint referencing an unknown public file must be rejected"
    );
}

/// Space freed on a storage sub-canister is reused by the next upload rather
/// than grown into.
///
/// The second file is larger than the 8 MiB bucket the canister's stable
/// memory grows by, so it cannot hide in slack left over from the first: if
/// the freed pages were not reused, the canister would have to grow.
#[test]
fn test_storage_limits_and_freeing_space() {
    // 1. Initialize collection canister. A storage sub-canister created in test
    //    mode is capped at `TEST_MODE_STORAGE_CEILING_BYTES` (500 MiB).
    let mut test_env: TestEnv = legacy_storage_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    const FIRST_BYTES: usize = 10_000_000;
    const SECOND_BYTES: usize = 9_000_000;
    let first_path = "/temp_first.bin";
    let second_path = "/temp_second.bin";

    // 2. Upload the first file (well inside the ceiling, so it must succeed)
    upload_bytes(
        pic,
        controller,
        collection_canister_id,
        &vec![0u8; FIRST_BYTES],
        first_path,
    )
    .expect("first file upload should succeed");

    // 3. Find the storage canister holding it
    let storage_canister_id =
        storage_canister_for_path(pic, controller, collection_canister_id, first_path);

    // 4. Verify initial sizes on the storage canister
    let initial_storage_size =
        crate::client::storage::get_storage_size(pic, controller, storage_canister_id, &());
    let initial_stored_files_size = crate::client::storage::get_stored_files_size_bytes(
        pic,
        controller,
        storage_canister_id,
        &(),
    );
    println!("Initial storage size: {}", initial_storage_size);
    println!("Initial stored files size: {}", initial_stored_files_size);
    assert_eq!(initial_stored_files_size, FIRST_BYTES as u64);
    assert!(
        initial_storage_size >= initial_stored_files_size as u128,
        "Physical storage size must be greater than or equal to logical files size"
    );

    // The ceiling is what the canister will accept, minus what it has already
    // allocated. Read it back rather than hardcoding it.
    let free_after_first = free_storage_bytes(pic, controller, storage_canister_id);
    assert!(
        free_after_first > 0,
        "a canister holding one file must still have room under the 500 MiB ceiling"
    );

    // 5. Delete the first file directly from the storage canister
    let remove_resp = crate::client::storage::remove_file(
        pic,
        controller,
        storage_canister_id,
        &bity_ic_storage_canister_api::updates::remove_file::Args {
            file_path: first_path.to_string(),
        },
    );
    println!("Remove file response: {:?}", remove_resp);

    // Verify stored files size dropped to 0
    let after_remove_stored_files_size = crate::client::storage::get_stored_files_size_bytes(
        pic,
        controller,
        storage_canister_id,
        &(),
    );
    println!(
        "Stored files size after remove: {}",
        after_remove_stored_files_size
    );
    assert_eq!(after_remove_stored_files_size, 0);

    // 6. Upload the second file (should SUCCEED now and fit inside the freed pages)
    upload_bytes(
        pic,
        controller,
        collection_canister_id,
        &vec![0u8; SECOND_BYTES],
        second_path,
    )
    .expect("second file upload should succeed after freeing space");

    // Verify final sizes and assert page reuse
    let final_storage_size =
        crate::client::storage::get_storage_size(pic, controller, storage_canister_id, &());
    let final_stored_files_size = crate::client::storage::get_stored_files_size_bytes(
        pic,
        controller,
        storage_canister_id,
        &(),
    );
    println!("Final storage size: {}", final_storage_size);
    println!("Final stored files size: {}", final_stored_files_size);
    assert_eq!(final_stored_files_size, SECOND_BYTES as u64);
    assert_eq!(
        final_storage_size, initial_storage_size,
        "Physical storage size should NOT grow (pages must be reused)"
    );

    // Verify that the second file was indeed uploaded to the same storage canister (reused space)
    assert_eq!(
        storage_canister_for_path(pic, controller, collection_canister_id, second_path),
        storage_canister_id,
        "The reused file must be stored in the same canister"
    );
}

/// A file that no longer fits the current storage canister is placed in a new one.
///
/// Splitting is driven entirely by the storage canister rejecting `init_upload`
/// once the declared size exceeds `ceiling - stable_size()`. The collection reads
/// any rejection as "that one is full", moves to the next sub-canister and spawns
/// one when it runs out. Nothing scales that ceiling down for a test:
/// `max_storage_size_for` is compiled into the storage wasm, and the collection's
/// `max_canister_storage_threshold` init arg is stored in state but never read on
/// the upload path.
///
/// Filling a canister to its 500 MiB test-mode ceiling with real uploads took
/// this test over 14 minutes and about 1.2 GB in the PocketIC server. Since the
/// canister decides on `stable_size()` alone, the test grows its stable memory
/// directly instead: zeros appended after the real contents, which leaves its
/// stable structures intact, until a known amount is left under the ceiling.
/// Real uploads then land on either side of that amount.
#[test]
fn test_storage_threshold_splitting() {
    let mut test_env = legacy_storage_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    // The first upload spawns the canister this test fills.
    let first_path = "/split_first.bin";
    upload_bytes(
        pic,
        controller,
        collection_canister_id,
        &vec![0u8; 4096],
        first_path,
    )
    .expect("the first upload should succeed");

    let first_canister =
        storage_canister_for_path(pic, controller, collection_canister_id, first_path);

    // Fill it up to 2 MiB under the ceiling. Both are whole 64 KiB pages.
    const LEFT_FREE: usize = 2 * MIB;
    pad_stable_memory(
        pic,
        first_canister,
        TEST_MODE_STORAGE_CEILING_BYTES as usize - LEFT_FREE,
    );
    assert_eq!(
        free_storage_bytes(pic, controller, first_canister),
        LEFT_FREE as u128,
        "the padded canister must report what was left under its ceiling"
    );

    // A file that still fits has to stay put: a split before the canister is
    // full would mean the collection is reading some other rejection as "full".
    let fits_path = "/split_fits.bin";
    upload_bytes(
        pic,
        controller,
        collection_canister_id,
        &vec![1u8; MIB],
        fits_path,
    )
    .expect("a file that fits should upload");
    assert_eq!(
        storage_canister_for_path(pic, controller, collection_canister_id, fits_path),
        first_canister,
        "a file that still fits must stay in the canister it was offered to"
    );

    // The next file does not fit, so the collection has to place it elsewhere.
    const OVERFLOW_BYTES: usize = 3 * MIB;
    let free = free_storage_bytes(pic, controller, first_canister);
    assert!(
        free < OVERFLOW_BYTES as u128,
        "the overflow file must be larger than the {free} bytes left, otherwise this proves nothing"
    );

    let overflow_path = "/split_overflow.bin";
    upload_bytes(
        pic,
        controller,
        collection_canister_id,
        &vec![2u8; OVERFLOW_BYTES],
        overflow_path,
    )
    .expect("an upload that overflows a canister must still succeed, in a new one");

    let overflow_canister =
        storage_canister_for_path(pic, controller, collection_canister_id, overflow_path);

    assert_ne!(
        overflow_canister, first_canister,
        "a file that no longer fits must be split into a new storage canister"
    );
}

/// Grows `canister`'s stable memory to `size` bytes by appending zeros after
/// its current contents. Sent gzipped: hundreds of MiB of zeros compress to
/// under a megabyte, and neither side holds them uncompressed in a request.
fn pad_stable_memory(pic: &PocketIc, canister: Principal, size: usize) {
    let contents = pic.get_stable_memory(canister);
    assert!(
        contents.len() <= size,
        "stable memory already holds {} bytes, more than the {size} to pad to",
        contents.len()
    );

    let mut gzipped = GzEncoder::new(Vec::new(), Compression::fast());
    gzipped.write_all(&contents).unwrap();
    let zeros = vec![0u8; MIB];
    let mut remaining = size - contents.len();
    while remaining > 0 {
        let n = remaining.min(MIB);
        gzipped.write_all(&zeros[..n]).unwrap();
        remaining -= n;
    }

    pic.set_stable_memory(canister, gzipped.finish().unwrap(), BlobCompression::Gzip);
}

/// The size limit on a single upload is decided at `init_upload`, from the
/// declared size alone, and it is inclusive.
///
/// The binding limit is the collection's own `MAX_CONTENT_SIZE` (100 MiB), which
/// `init_upload` checks before it consults any storage sub-canister. It sits well
/// under a test-mode storage canister's 500 MiB capacity ceiling
/// (`TEST_MODE_STORAGE_CEILING_BYTES`), so no upload the collection will accept
/// can be too large for a fresh sub-canister to hold. That is the difference from
/// when this test was written against a 50 MiB ceiling, where the sub-canister was
/// the binding limit and a 55 MB file was refused by the whole fleet.
///
/// The ceiling still decides where a file goes once a canister has filled up, and
/// that is covered by `test_storage_threshold_splitting`.
///
/// Nothing here moves any bytes: `init_upload` rules on the declared size, so the
/// declaration is the whole behaviour under test.
#[test]
fn test_storage_edge_cases() {
    let mut test_env: TestEnv = legacy_storage_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    // --- A file of exactly the maximum content size is accepted ---
    let exact_path = "/edge_exact_limit.bin";
    crate::client::core_nft::init_upload(
        pic,
        controller,
        collection_canister_id,
        &core_nft_common::types::management::init_upload::Args {
            file_path: exact_path.to_string(),
            file_hash: Some("dummy_hash".to_string()),
            file_size: MAX_CONTENT_SIZE,
            chunk_size: None,
        },
    )
    .expect("a file of exactly the maximum content size must be accepted");

    // Acceptance means a storage sub-canister took the reservation, so the upload
    // is now in progress rather than unknown. (The path cannot be resolved to its
    // canister over HTTP yet: the collection only serves a redirect once an upload
    // is finalized.)
    let status = get_upload_status(
        pic,
        controller,
        collection_canister_id,
        &exact_path.to_string(),
    );
    assert!(
        matches!(status, Ok(UploadState::Init) | Ok(UploadState::InProgress)),
        "the accepted upload must be registered as in progress, got {status:?}"
    );

    cancel_upload(
        pic,
        controller,
        collection_canister_id,
        &core_nft_common::types::management::cancel_upload::Args {
            file_path: exact_path.to_string(),
        },
    )
    .expect("the reserved upload should cancel cleanly");

    // --- One byte over is rejected, and rejected by the collection itself ---
    let init_result = crate::client::core_nft::init_upload(
        pic,
        controller,
        collection_canister_id,
        &core_nft_common::types::management::init_upload::Args {
            file_path: "/edge_over_limit.bin".to_string(),
            file_hash: Some("dummy_hash".to_string()),
            file_size: MAX_CONTENT_SIZE + 1,
            chunk_size: None,
        },
    );
    assert!(
        matches!(
            init_result,
            Err(core_nft_common::types::management::init_upload::InitUploadError::ContentTooLarge)
        ),
        "one byte over the maximum content size must be refused by the collection, got {init_result:?}"
    );
}

/// The first upload to a storage-canister collection spawns a sub-canister
/// funded with the default test-mode endowment, and an upload that declares no
/// hash lands there and comes back byte for byte.
///
/// The pass-through is the point: 0.7 made `file_hash` an `opt text`, and the
/// collection forwards `None` to the storage canister rather than computing a
/// hash of its own. Asserting only on the finalize response would not notice a
/// file that was accepted and then stored empty or truncated, so the bytes are
/// read back over the HTTP gateway.
///
/// The endowment is `INITIAL_CYCLES_BALANCE_TEST_MODE` (0.5 T), paid out of the
/// collection's balance. canfund's test-mode floor is 0.3 T with a 0.5 T refill,
/// both inline in `StorageCyclesConfig::funding_config` in core_nft_common, and
/// the point of those numbers is that a healthy storage canister sits above the
/// floor and is therefore never topped up out of the collection's balance. So
/// the assertion is that the canister is still comfortably above the floor, not
/// that it holds some absolute amount: a balance below it would mean canfund is
/// about to bill the collection, and a balance above the endowment would mean it
/// already has.
#[test]
fn test_upload_without_declared_hash_lands_in_a_funded_storage_canister() {
    let mut test_env: TestEnv = legacy_storage_test_setup();

    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        ..
    } = test_env;

    let initial_collection_cycles = pic.cycle_balance(collection_canister_id);

    let upload_path = "/no_declared_hash.bin".to_string();
    let data = vec![7u8; 5000];

    init_upload(
        pic,
        controller,
        collection_canister_id,
        &(init_upload::Args {
            file_path: upload_path.clone(),
            file_hash: None,
            file_size: data.len() as u64,
            chunk_size: None,
        }),
    )
    .expect("init_upload without a declared hash should succeed");

    store_chunk(
        pic,
        controller,
        collection_canister_id,
        &(store_chunk::Args {
            file_path: upload_path.clone(),
            chunk_id: Nat::from(0u64),
            chunk_data: data.clone(),
        }),
    )
    .expect("store_chunk should succeed");

    let finalize_resp = finalize_upload(
        pic,
        controller,
        collection_canister_id,
        &(finalize_upload::Args {
            file_path: upload_path.clone(),
        }),
    )
    .expect("finalize_upload should succeed when no hash was declared");

    assert!(
        finalize_resp.url.contains(&upload_path),
        "unexpected url: {}",
        finalize_resp.url
    );

    // Read it back the way a browser does: the collection answers 307 with the
    // storage canister it delegated to, and that canister serves the bytes.
    let (rt, http_gateway) = setup_http_client(pic);

    let redirect = rt.block_on(async {
        http_gateway
            .request(HttpGatewayRequestArgs {
                canister_id: collection_canister_id,
                canister_request: Request::builder()
                    .uri(upload_path.as_str())
                    .body(Bytes::new())
                    .unwrap(),
            })
            .send()
            .await
    });

    assert_eq!(
        redirect.canister_response.status(),
        307,
        "the collection must redirect the upload path to its storage canister"
    );

    let location = redirect
        .canister_response
        .headers()
        .get("location")
        .expect("redirect must carry a location")
        .to_str()
        .unwrap()
        .to_string();

    let storage_canister_id = Principal::from_str(
        location
            .split('.')
            .next()
            .unwrap()
            .replace("http://", "")
            .replace("https://", "")
            .as_str(),
    )
    .unwrap();
    assert_ne!(
        storage_canister_id, collection_canister_id,
        "the file must be stored in a storage sub-canister, not in the collection"
    );

    // File bytes are only served on the raw domain; a certified-domain request
    // redirects there rather than serving.
    let served = raw_get(&rt, &http_gateway, storage_canister_id, &location);
    assert_eq!(
        served.canister_response.status(),
        200,
        "the storage canister must serve a file uploaded without a declared hash"
    );

    rt.block_on(async {
        let body = served
            .canister_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        assert_eq!(
            body, data,
            "the bytes served back must be the bytes uploaded"
        );
    });

    // The spawn was paid for by the collection, and left the storage canister
    // holding its endowment.
    assert!(
        pic.cycle_balance(collection_canister_id) < initial_collection_cycles,
        "Collection canister should have spent cycles"
    );

    const CANFUND_TEST_MODE_FLOOR: u128 = 300_000_000_000;
    let storage_cycles = pic.cycle_balance(storage_canister_id);
    assert!(
        storage_cycles > CANFUND_TEST_MODE_FLOOR,
        "Storage canister {storage_canister_id} fell under the canfund top-up floor: {storage_cycles} <= {CANFUND_TEST_MODE_FLOOR}"
    );
    assert!(
        storage_cycles <= INITIAL_CYCLES_BALANCE_TEST_MODE,
        "Storage canister {storage_canister_id} was topped up past its endowment: {storage_cycles} > {INITIAL_CYCLES_BALANCE_TEST_MODE}"
    );
}
