use crate::client::core_nft::{
    icrc3_get_properties, icrc3_supported_block_types, icrc7_atomic_batch_transfers,
    icrc7_balance_of, icrc7_collection_metadata, icrc7_description, icrc7_logo,
    icrc7_max_memo_size, icrc7_max_take_value, icrc7_name, icrc7_owner_of, icrc7_permitted_drift,
    icrc7_supply_cap, icrc7_symbol, icrc7_token_metadata, icrc7_total_supply, icrc7_transfer,
    icrc7_tx_window, update_nft_metadata,
};
use crate::core_suite::setup::default_test_setup;
use crate::core_suite::setup::setup::TestEnv;
use crate::utils::{
    create_default_icrc97_metadata, create_default_metadata, extract_metadata_file_path,
    fetch_metadata_json, mint_nft, random_principal, setup_http_client, upload_metadata,
};
use candid::{Encode, Nat, Principal};
use core_nft_common::types::icrc7;
use core_nft_common::types::icrc7::icrc7_transfer::TransferError;
use core_nft_common::types::update_nft_metadata;
use icrc_ledger_types::icrc::generic_value::ICRC3Value as Value;
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::PocketIc;
use serde_bytes::ByteBuf;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;

fn account(owner: Principal) -> Account {
    Account {
        owner,
        subaccount: None,
    }
}

fn tokens(pic: &PocketIc, caller: Principal, collection_canister_id: Principal) -> Vec<Nat> {
    crate::client::pocket::unwrap_response::<icrc7::icrc7_tokens::Response>(pic.query_call(
        collection_canister_id,
        caller,
        "icrc7_tokens",
        Encode!(&(), &()).unwrap(),
    ))
}

fn tokens_of(
    pic: &PocketIc,
    caller: Principal,
    collection_canister_id: Principal,
    owner: Principal,
) -> Vec<Nat> {
    crate::client::pocket::unwrap_response::<icrc7::icrc7_tokens_of::Response>(pic.query_call(
        collection_canister_id,
        caller,
        "icrc7_tokens_of",
        Encode!(&account(owner), &(), &()).unwrap(),
    ))
}

fn owner_of(
    pic: &PocketIc,
    caller: Principal,
    collection_canister_id: Principal,
    token_id: &Nat,
) -> Option<Account> {
    icrc7_owner_of(pic, caller, collection_canister_id, &vec![token_id.clone()])[0].clone()
}

fn transfer_one(
    pic: &mut PocketIc,
    caller: Principal,
    collection_canister_id: Principal,
    token_id: &Nat,
    to: Principal,
    created_at_time: Option<u64>,
) -> Result<Nat, TransferError> {
    let response = icrc7_transfer(
        pic,
        caller,
        collection_canister_id,
        &vec![icrc7::TransferArg {
            to: account(to),
            token_id: token_id.clone(),
            memo: None,
            from_subaccount: None,
            created_at_time,
        }],
    );
    response[0].clone().expect("one transfer, one result")
}

fn collection_total_supply(metadata: &[(String, Value)]) -> Nat {
    metadata
        .iter()
        .find(|(key, _)| key == "icrc7:total_supply")
        .map(|(_, value)| match value {
            Value::Nat(n) => n.clone(),
            _ => panic!("icrc7:total_supply is not a Nat: {:?}", value),
        })
        .expect("icrc7:total_supply is missing")
}

/// Every collection-level query on one instance: first the values the init
/// args fix, then the supply and token listings from empty through two mints.
#[test]
fn test_icrc7_collection_queries() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    assert_eq!(
        icrc7_name(pic, controller, collection_canister_id, &()),
        "MyCollection"
    );
    assert_eq!(
        icrc7_symbol(pic, controller, collection_canister_id, &()),
        "MC"
    );
    assert_eq!(
        icrc7_description(pic, controller, collection_canister_id, &()),
        None
    );
    assert_eq!(icrc7_logo(pic, controller, collection_canister_id, &()), None);
    assert_eq!(
        icrc7_max_memo_size(pic, controller, collection_canister_id, &()),
        None
    );
    assert_eq!(
        icrc7_atomic_batch_transfers(pic, controller, collection_canister_id, &()),
        None
    );
    assert_eq!(
        icrc7_tx_window(pic, controller, collection_canister_id, &()),
        None
    );
    assert_eq!(
        icrc7_permitted_drift(pic, controller, collection_canister_id, &()),
        None
    );
    assert_eq!(
        icrc7_max_take_value(pic, controller, collection_canister_id, &()),
        None
    );

    let block_types = icrc3_supported_block_types(pic, controller, collection_canister_id, &());
    for expected_type in ["7mint", "7burn", "7xfer", "7update_token"] {
        assert!(
            block_types.iter().any(|bt| bt.block_type == expected_type),
            "Expected block type '{}' not found in supported types {:?}",
            expected_type,
            block_types
        );
    }

    let props = icrc3_get_properties(pic, controller, collection_canister_id, &());
    assert!(
        props.max_transactions_in_window > Nat::from(0u64),
        "Max transactions per window should be > 0"
    );
    assert!(
        props.max_blocks_per_response > Nat::from(0u64),
        "Max blocks per response should be > 0"
    );

    // Empty collection.
    let metadata = icrc7_collection_metadata(pic, controller, collection_canister_id, &());
    assert!(metadata
        .iter()
        .any(|(key, value)| { key == "icrc7:symbol" && matches!(value, Value::Text(_)) }));
    assert!(metadata
        .iter()
        .any(|(key, value)| { key == "icrc7:name" && matches!(value, Value::Text(_)) }));
    let mut sorted_metadata = metadata.clone();
    sorted_metadata.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(metadata, sorted_metadata, "collection metadata is sorted");
    assert_eq!(collection_total_supply(&metadata), Nat::from(0u64));
    assert_eq!(
        icrc7_total_supply(pic, controller, collection_canister_id, &()),
        Nat::from(0u64)
    );
    assert!(tokens(pic, controller, collection_canister_id).is_empty());
    assert!(tokens_of(pic, controller, collection_canister_id, nft_owner1).is_empty());

    // One token, held by owner1.
    mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("first mint");

    let metadata = icrc7_collection_metadata(pic, controller, collection_canister_id, &());
    assert_eq!(collection_total_supply(&metadata), Nat::from(1u64));
    assert_eq!(
        icrc7_total_supply(pic, controller, collection_canister_id, &()),
        Nat::from(1u64)
    );
    assert_eq!(tokens(pic, controller, collection_canister_id).len(), 1);
    assert_eq!(
        tokens_of(pic, controller, collection_canister_id, nft_owner1).len(),
        1
    );

    // A second token, held by owner2.
    mint_nft(
        pic,
        account(nft_owner2),
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("second mint");

    assert_eq!(
        icrc7_total_supply(pic, controller, collection_canister_id, &()),
        Nat::from(2u64)
    );
    assert_eq!(tokens(pic, controller, collection_canister_id).len(), 2);
    assert_eq!(
        tokens_of(pic, controller, collection_canister_id, nft_owner2).len(),
        1
    );
}

#[test]
fn test_icrc7_token_metadata_multiple_insert() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        ..
    } = test_env;

    let metadata_json = json!({
        "description": "test",
        "name": "test1",
        "attributes": [
            {
                "trait_type": "test1",
                "value": "test1"
            },
            {
                "trait_type": "test2",
                "value": "test2"
            },
            {
                "trait_type": "test4",
                "value": 1.4,
                "display_type": "number"
            },
            {
                "display_type": "boost_percentage",
                "trait_type": "test10",
                "value": 10
            },
            {
                "display_type": "test3",
                "trait_type": "Generation",
                "value": 2
            }
        ]
    });

    let metadata_url =
        upload_metadata(pic, controller, collection_canister_id, metadata_json).unwrap();

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_icrc97_metadata(metadata_url),
    )
    .expect("mint");

    let metadata_json_1 = json!({
        "description": "First metadata description",
        "name": "First NFT",
        "attributes": [
            {
                "trait_type": "test1",
                "value": "test1"
            },
            {
                "trait_type": "test2",
                "value": 1
            },
            {
                "trait_type": "test3",
                "value": "blob_data"
            }
        ]
    });

    let metadata_url_1 =
        upload_metadata(pic, controller, collection_canister_id, metadata_json_1).unwrap();

    let update_nft_metadata_args = update_nft_metadata::Args {
        token_id: token_id.clone(),
        metadata: create_default_icrc97_metadata(metadata_url_1.clone()),
        memo: None,
    };

    let ret = update_nft_metadata(
        pic,
        controller,
        collection_canister_id,
        &update_nft_metadata_args,
    );
    assert!(ret.is_ok(), "first update: {:?}", ret);

    let metadata = icrc7_token_metadata(
        pic,
        controller,
        collection_canister_id,
        &vec![token_id.clone()],
    );

    assert_eq!(
        metadata[0].clone().unwrap()[0].0,
        "icrc97:metadata".to_string()
    );
    assert_eq!(
        metadata[0].clone().unwrap()[0].1,
        Value::Array(vec![Value::Text(metadata_url_1.to_string())])
    );

    let metadata_json_2 = json!({
        "description": "Second metadata description",
        "name": "Second NFT",
        "attributes": [
            {
                "trait_type": "test4",
                "value": "test4"
            },
            {
                "trait_type": "test5",
                "value": 2
            }
        ]
    });

    let metadata_url_2 =
        upload_metadata(pic, controller, collection_canister_id, metadata_json_2).unwrap();

    let update_nft_metadata_args_2 = update_nft_metadata::Args {
        token_id: token_id.clone(),
        metadata: create_default_icrc97_metadata(metadata_url_2.clone()),
        memo: None,
    };

    let ret = update_nft_metadata(
        pic,
        controller,
        collection_canister_id,
        &update_nft_metadata_args_2,
    );
    assert!(ret.is_ok(), "second update: {:?}", ret);

    let metadata_2 = icrc7_token_metadata(
        pic,
        controller,
        collection_canister_id,
        &vec![token_id.clone()],
    );

    assert_eq!(
        metadata_2[0].clone().unwrap()[0].0,
        "icrc97:metadata".to_string()
    );
    assert_eq!(
        metadata_2[0].clone().unwrap()[0].1,
        Value::Array(vec![Value::Text(metadata_url_2.to_string())])
    );

    let (rt, http_gateway) = setup_http_client(pic);
    let metadata_file_path = extract_metadata_file_path(&metadata_url_2);
    let parsed_metadata = fetch_metadata_json(
        &rt,
        &http_gateway,
        collection_canister_id,
        &metadata_file_path,
        true,
    );
    assert_eq!(
        parsed_metadata
            .get("description")
            .unwrap()
            .as_str()
            .unwrap(),
        "Second metadata description"
    );
    assert_eq!(
        parsed_metadata.get("name").unwrap().as_str().unwrap(),
        "Second NFT"
    );

    let attributes = parsed_metadata
        .get("attributes")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(
        attributes[0].get("trait_type").unwrap().as_str().unwrap(),
        "test4"
    );
    assert_eq!(
        attributes[0].get("value").unwrap().as_str().unwrap(),
        "test4"
    );

    assert_eq!(
        attributes[1].get("trait_type").unwrap().as_str().unwrap(),
        "test5"
    );
    assert_eq!(attributes[1].get("value").unwrap().as_i64().unwrap(), 2);
}

#[test]
fn test_icrc7_supply_cap() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        ..
    } = test_env;

    let supply_cap = icrc7_supply_cap(pic, controller, collection_canister_id, &())
        .unwrap_or(Nat::from(100u64))
        .0
        .try_into()
        .unwrap_or(100u64);

    for i in 0..supply_cap {
        let mint_return = mint_nft(
            pic,
            account(nft_owner1),
            controller,
            collection_canister_id,
            create_default_metadata(),
        );
        assert!(mint_return.is_ok(), "mint {}: {:?}", i, mint_return);
    }

    let mint_return = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_metadata(),
    );
    assert!(mint_return.is_err());

    let total_supply = icrc7_total_supply(pic, controller, collection_canister_id, &());
    assert_eq!(total_supply, Nat::from(supply_cap));
}

#[test]
fn test_icrc7_transfer_with_metadata_updates() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let metadata_json = json!({
        "description": "test",
        "name": "test1",
        "attributes": [
            {
                "trait_type": "test1",
                "value": "test1"
            },
            {
                "trait_type": "test2",
                "value": "test2"
            },
            {
                "trait_type": "test4",
                "value": 1.4,
                "display_type": "number"
            },
            {
                "display_type": "boost_percentage",
                "trait_type": "test10",
                "value": 10
            },
            {
                "display_type": "test3",
                "trait_type": "Generation",
                "value": 2
            }
        ]
    });

    let metadata_url =
        upload_metadata(pic, controller, collection_canister_id, metadata_json).unwrap();

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_icrc97_metadata(metadata_url),
    )
    .expect("mint");

    let current_time = pic.get_time().as_nanos_since_unix_epoch();

    let metadata_json_1 = json!({
        "description": "Pretransfer metadata",
        "name": "test1",
        "attributes": [
            {
                "trait_type": "test1",
                "value": "test1"
            },
            {
                "trait_type": "test2",
                "value": 1
            }
        ]
    });

    let metadata_url_1 =
        upload_metadata(pic, controller, collection_canister_id, metadata_json_1).unwrap();

    let update_nft_metadata_args = update_nft_metadata::Args {
        token_id: token_id.clone(),
        metadata: create_default_icrc97_metadata(metadata_url_1),
        memo: None,
    };

    let ret = update_nft_metadata(
        pic,
        controller,
        collection_canister_id,
        &update_nft_metadata_args,
    );
    assert!(ret.is_ok(), "pre-transfer update: {:?}", ret);

    let transfer_response = transfer_one(
        pic,
        nft_owner1,
        collection_canister_id,
        &token_id,
        nft_owner2,
        Some(current_time),
    );
    assert!(transfer_response.is_ok(), "{:?}", transfer_response);

    let metadata_json_2 = json!({
        "description": "Posttransfer metadata",
        "name": "test2",
        "attributes": [
            {
                "trait_type": "test3",
                "value": "test3"
            },
            {
                "trait_type": "test4",
                "value": 2
            }
        ]
    });

    let metadata_url_2 =
        upload_metadata(pic, controller, collection_canister_id, metadata_json_2).unwrap();

    let update_nft_metadata_args_2 = update_nft_metadata::Args {
        token_id: token_id.clone(),
        metadata: create_default_icrc97_metadata(metadata_url_2.clone()),
        memo: None,
    };

    let ret = update_nft_metadata(
        pic,
        controller,
        collection_canister_id,
        &update_nft_metadata_args_2,
    );
    assert!(ret.is_ok(), "post-transfer update: {:?}", ret);

    assert_eq!(
        owner_of(pic, controller, collection_canister_id, &token_id),
        Some(account(nft_owner2))
    );

    let metadata = icrc7_token_metadata(
        pic,
        controller,
        collection_canister_id,
        &vec![token_id.clone()],
    );
    assert_eq!(
        metadata[0].clone().unwrap()[0].0,
        "icrc97:metadata".to_string()
    );
    assert_eq!(
        metadata[0].clone().unwrap()[0].1,
        Value::Array(vec![Value::Text(metadata_url_2.to_string())])
    );

    let (rt, http_gateway) = setup_http_client(pic);
    let metadata_file_path = extract_metadata_file_path(&metadata_url_2);
    let parsed_metadata = fetch_metadata_json(
        &rt,
        &http_gateway,
        collection_canister_id,
        &metadata_file_path,
        true,
    );

    assert_eq!(
        parsed_metadata
            .get("description")
            .unwrap()
            .as_str()
            .unwrap(),
        "Posttransfer metadata"
    );
    assert_eq!(
        parsed_metadata.get("name").unwrap().as_str().unwrap(),
        "test2"
    );

    let attributes = parsed_metadata
        .get("attributes")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(
        attributes[0].get("trait_type").unwrap().as_str().unwrap(),
        "test3"
    );
    assert_eq!(
        attributes[0].get("value").unwrap().as_str().unwrap(),
        "test3"
    );

    assert_eq!(
        attributes[1].get("trait_type").unwrap().as_str().unwrap(),
        "test4"
    );
    assert_eq!(attributes[1].get("value").unwrap().as_i64().unwrap(), 2);
}

/// One batch of three transfers whose args vary per entry: the first sends
/// neither memo nor `created_at_time`, the second a memo and the current
/// time, the third a memo and a time 2 ms ahead, inside the permitted drift.
#[test]
fn test_icrc7_transfer_batch() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let token_ids: Vec<Nat> = (0..3)
        .map(|i| {
            mint_nft(
                pic,
                account(nft_owner1),
                controller,
                collection_canister_id,
                create_default_metadata(),
            )
            .unwrap_or_else(|e| panic!("mint {}: {:?}", i, e))
        })
        .collect();

    let current_time = pic.get_time().as_nanos_since_unix_epoch();

    let transfer_args: Vec<icrc7::TransferArg> = token_ids
        .iter()
        .enumerate()
        .map(|(i, token_id)| icrc7::TransferArg {
            to: account(nft_owner2),
            token_id: token_id.clone(),
            memo: (i > 0).then(|| ByteBuf::from(format!("memo{}", i).into_bytes())),
            from_subaccount: None,
            created_at_time: (i > 0).then(|| current_time + (i as u64 - 1) * 2_000_000),
        })
        .collect();

    let transfer_response = icrc7_transfer(pic, nft_owner1, collection_canister_id, &transfer_args);

    assert_eq!(transfer_response.len(), token_ids.len());
    for (i, response) in transfer_response.into_iter().enumerate() {
        assert!(
            matches!(response, Some(Ok(_))),
            "transfer {}: {:?}",
            i,
            response
        );
    }

    for token_id in &token_ids {
        assert_eq!(
            owner_of(pic, controller, collection_canister_id, token_id),
            Some(account(nft_owner2))
        );
    }
}

/// The checks a single transfer goes through, on one token: a failed transfer
/// leaves the token where it was, so the failures run first while owner1
/// holds it, then the two accepted timestamps move it to owner2 and back.
///
/// The clock moves 100 ms before each call so that the per-token rate limit
/// (5 calls in 60 ms, failed calls included) never answers in place of the
/// check under test.
#[test]
fn test_icrc7_transfer_validation() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    let next_call_time = |pic: &PocketIc| {
        pic.advance_time(Duration::from_millis(100));
        pic.get_time().as_nanos_since_unix_epoch()
    };

    // 100 ms ahead is past the default 50 ms permitted drift.
    let now = next_call_time(pic);
    assert_eq!(
        transfer_one(
            pic,
            nft_owner1,
            collection_canister_id,
            &token_id,
            nft_owner2,
            Some(now + 100_000_000),
        ),
        Err(TransferError::CreatedInFuture {
            ledger_time: Nat::from(now),
        })
    );

    // An hour back is past the default 10 s transaction window.
    let now = next_call_time(pic);
    assert_eq!(
        transfer_one(
            pic,
            nft_owner1,
            collection_canister_id,
            &token_id,
            nft_owner2,
            Some(now - 3_600_000_000_000),
        ),
        Err(TransferError::TooOld)
    );

    // The anonymous principal cannot receive a token.
    let now = next_call_time(pic);
    assert_eq!(
        transfer_one(
            pic,
            nft_owner1,
            collection_canister_id,
            &token_id,
            Principal::anonymous(),
            Some(now),
        ),
        Err(TransferError::InvalidRecipient)
    );

    assert_eq!(
        owner_of(pic, controller, collection_canister_id, &token_id),
        Some(account(nft_owner1)),
        "failed transfers leave the token in place"
    );

    // 10 ms ahead is within the permitted drift.
    let now = next_call_time(pic);
    let response = transfer_one(
        pic,
        nft_owner1,
        collection_canister_id,
        &token_id,
        nft_owner2,
        Some(now + 10_000_000),
    );
    assert!(response.is_ok(), "within drift: {:?}", response);
    assert_eq!(
        owner_of(pic, controller, collection_canister_id, &token_id),
        Some(account(nft_owner2))
    );

    // 5 s back is old but still inside the transaction window.
    let now = next_call_time(pic);
    let response = transfer_one(
        pic,
        nft_owner2,
        collection_canister_id,
        &token_id,
        nft_owner1,
        Some(now - 5_000_000_000),
    );
    assert!(response.is_ok(), "old but valid: {:?}", response);
    assert_eq!(
        owner_of(pic, controller, collection_canister_id, &token_id),
        Some(account(nft_owner1))
    );
}

#[test]
fn test_icrc7_transfer_batch_with_subaccounts() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let subaccount1 = Some([1u8; 32]);
    let subaccount2 = Some([2u8; 32]);
    let subaccount_for = |i: usize| if i % 2 == 0 { subaccount1 } else { subaccount2 };

    let token_ids: Vec<Nat> = (0..3)
        .map(|i| {
            mint_nft(
                pic,
                Account {
                    owner: nft_owner1,
                    subaccount: subaccount_for(i),
                },
                controller,
                collection_canister_id,
                create_default_metadata(),
            )
            .unwrap_or_else(|e| panic!("mint {}: {:?}", i, e))
        })
        .collect();

    let current_time = pic.get_time().as_nanos_since_unix_epoch();

    let transfer_args: Vec<icrc7::TransferArg> = token_ids
        .iter()
        .enumerate()
        .map(|(i, token_id)| icrc7::TransferArg {
            to: Account {
                owner: nft_owner2,
                subaccount: subaccount_for(i),
            },
            token_id: token_id.clone(),
            memo: None,
            from_subaccount: Some(ByteBuf::from(subaccount_for(i).unwrap())),
            created_at_time: Some(current_time),
        })
        .collect();

    let transfer_response = icrc7_transfer(pic, nft_owner1, collection_canister_id, &transfer_args);

    assert_eq!(transfer_response.len(), token_ids.len());
    for (i, response) in transfer_response.into_iter().enumerate() {
        assert!(
            matches!(response, Some(Ok(_))),
            "transfer {}: {:?}",
            i,
            response
        );
    }

    // Every token is now owned by nft_owner2 under the matching subaccount.
    for (i, token_id) in token_ids.iter().enumerate() {
        assert_eq!(
            owner_of(pic, controller, collection_canister_id, token_id),
            Some(Account {
                owner: nft_owner2,
                subaccount: subaccount_for(i),
            })
        );
    }
}

#[test]
fn test_icrc7_transfer_with_max_memo_size() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    let current_time = pic.get_time().as_nanos_since_unix_epoch();

    let max_memo_size = icrc7_max_memo_size(pic, controller, collection_canister_id, &())
        .unwrap_or(Nat::from(icrc7::DEFAULT_MAX_MEMO_SIZE))
        .0
        .try_into()
        .unwrap_or(icrc7::DEFAULT_MAX_MEMO_SIZE as usize);

    let memo = vec![0u8; max_memo_size];

    let transfer_args = vec![icrc7::TransferArg {
        to: account(nft_owner2),
        token_id: token_id.clone(),
        memo: Some(ByteBuf::from(memo)),
        from_subaccount: None,
        created_at_time: Some(current_time),
    }];

    let transfer_response = icrc7_transfer(pic, nft_owner1, collection_canister_id, &transfer_args);

    assert!(
        matches!(transfer_response[0], Some(Ok(_))),
        "{:?}",
        transfer_response
    );

    assert_eq!(
        owner_of(pic, controller, collection_canister_id, &token_id),
        Some(account(nft_owner2))
    );
}

#[test]
fn test_icrc7_transfer_chain() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();
    let nft_owner4 = random_principal();

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    let current_time = pic.get_time().as_nanos_since_unix_epoch();

    for (from, to) in [
        (nft_owner1, nft_owner2),
        (nft_owner2, nft_owner3),
        (nft_owner3, nft_owner4),
    ] {
        let response = transfer_one(
            pic,
            from,
            collection_canister_id,
            &token_id,
            to,
            Some(current_time),
        );
        assert!(response.is_ok(), "{} -> {}: {:?}", from, to, response);
    }

    assert_eq!(
        owner_of(pic, controller, collection_canister_id, &token_id),
        Some(account(nft_owner4))
    );
}

#[test]
fn test_icrc7_mint_with_complex_hashmap_metadata() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        ..
    } = test_env;

    // Create complex metadata with different data types
    let complex_metadata = vec![
        ("name".to_string(), Value::Text("Complex NFT".to_string())),
        (
            "description".to_string(),
            Value::Text("NFT with complex metadata".to_string()),
        ),
        (
            "image".to_string(),
            Value::Text("https://example.com/complex.png".to_string()),
        ),
        (
            "animation_url".to_string(),
            Value::Text("https://example.com/animation.mp4".to_string()),
        ),
        (
            "background_color".to_string(),
            Value::Text("000000".to_string()),
        ),
        (
            "youtube_url".to_string(),
            Value::Text("https://youtube.com/watch?v=example".to_string()),
        ),
        (
            "properties".to_string(),
            Value::Map(BTreeMap::from([
                (
                    "files".to_string(),
                    Value::Array(vec![
                        Value::Map(BTreeMap::from([
                            (
                                "uri".to_string(),
                                Value::Text("https://example.com/file1.png".to_string()),
                            ),
                            ("type".to_string(), Value::Text("image/png".to_string())),
                            ("size".to_string(), Value::Nat(Nat::from(1024u64))),
                        ])),
                        Value::Map(BTreeMap::from([
                            (
                                "uri".to_string(),
                                Value::Text("https://example.com/file2.mp4".to_string()),
                            ),
                            ("type".to_string(), Value::Text("video/mp4".to_string())),
                            ("size".to_string(), Value::Nat(Nat::from(2048u64))),
                        ])),
                    ]),
                ),
                ("category".to_string(), Value::Text("image".to_string())),
                ("max_supply".to_string(), Value::Nat(Nat::from(1000u64))),
                ("price".to_string(), Value::Int(candid::Int::from(1000000))),
            ])),
        ),
        (
            "attributes".to_string(),
            Value::Array(vec![
                Value::Map(BTreeMap::from([
                    ("trait_type".to_string(), Value::Text("Rarity".to_string())),
                    ("value".to_string(), Value::Text("Epic".to_string())),
                    (
                        "display_type".to_string(),
                        Value::Text("boost_percentage".to_string()),
                    ),
                ])),
                Value::Map(BTreeMap::from([
                    ("trait_type".to_string(), Value::Text("Level".to_string())),
                    ("value".to_string(), Value::Nat(Nat::from(50u64))),
                    ("max_value".to_string(), Value::Nat(Nat::from(100u64))),
                ])),
                Value::Map(BTreeMap::from([
                    ("trait_type".to_string(), Value::Text("Power".to_string())),
                    ("value".to_string(), Value::Int(candid::Int::from(500))),
                ])),
                Value::Map(BTreeMap::from([
                    ("trait_type".to_string(), Value::Text("Element".to_string())),
                    ("value".to_string(), Value::Text("Fire".to_string())),
                ])),
            ]),
        ),
    ];

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        complex_metadata,
    )
    .expect("mint");

    let metadata = icrc7_token_metadata(
        pic,
        controller,
        collection_canister_id,
        &vec![token_id.clone()],
    );

    let token_metadata = metadata[0].clone().unwrap();

    assert!(token_metadata.iter().any(|(key, value)| {
        key == "name" && matches!(value, Value::Text(text) if text == "Complex NFT")
    }));

    assert!(token_metadata.iter().any(|(key, value)| {
        key == "description"
            && matches!(value, Value::Text(text) if text == "NFT with complex metadata")
    }));

    assert!(token_metadata.iter().any(|(key, value)| {
        key == "image"
            && matches!(value, Value::Text(text) if text == "https://example.com/complex.png")
    }));

    assert!(token_metadata
        .iter()
        .any(|(key, value)| { key == "properties" && matches!(value, Value::Map(_)) }));

    let Some((_, Value::Array(attributes))) =
        token_metadata.iter().find(|(key, _)| key == "attributes")
    else {
        panic!("attributes is missing or not an array: {:?}", token_metadata);
    };
    assert_eq!(attributes.len(), 4);

    // First attribute (Rarity)
    let Value::Map(first_attr) = &attributes[0] else {
        panic!("attribute 0 is not a map: {:?}", attributes[0]);
    };
    assert_eq!(
        first_attr.get("trait_type"),
        Some(&Value::Text("Rarity".to_string()))
    );
    assert_eq!(first_attr.get("value"), Some(&Value::Text("Epic".to_string())));
}

#[test]
fn test_icrc7_mint_with_hashmap_and_update_metadata() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        ..
    } = test_env;

    let initial_metadata = vec![
        ("name".to_string(), Value::Text("Initial NFT".to_string())),
        (
            "description".to_string(),
            Value::Text("Initial description".to_string()),
        ),
        ("level".to_string(), Value::Nat(Nat::from(1u64))),
    ];

    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        initial_metadata,
    )
    .expect("mint");

    let initial_metadata_result = icrc7_token_metadata(
        pic,
        controller,
        collection_canister_id,
        &vec![token_id.clone()],
    );

    let initial_token_metadata = initial_metadata_result[0].clone().unwrap();
    assert!(initial_token_metadata.iter().any(|(key, value)| {
        key == "name" && matches!(value, Value::Text(text) if text == "Initial NFT")
    }));

    let updated_metadata = vec![
        ("name".to_string(), Value::Text("Updated NFT".to_string())),
        (
            "description".to_string(),
            Value::Text("Updated description".to_string()),
        ),
        ("level".to_string(), Value::Nat(Nat::from(10u64))),
        (
            "new_attribute".to_string(),
            Value::Text("New value".to_string()),
        ),
        ("power".to_string(), Value::Int(candid::Int::from(100))),
    ];

    let update_nft_metadata_args = update_nft_metadata::Args {
        token_id: token_id.clone(),
        metadata: updated_metadata,
        memo: None,
    };

    let update_result = update_nft_metadata(
        pic,
        controller,
        collection_canister_id,
        &update_nft_metadata_args,
    );

    assert!(update_result.is_ok(), "{:?}", update_result);

    let updated_metadata_result = icrc7_token_metadata(
        pic,
        controller,
        collection_canister_id,
        &vec![token_id.clone()],
    );

    let updated_token_metadata = updated_metadata_result[0].clone().unwrap();

    // Entries come back sorted by key, so the description leads.
    assert_eq!(
        updated_token_metadata[0],
        (
            "description".to_string(),
            Value::Text("Updated description".to_string())
        )
    );

    assert!(updated_token_metadata.iter().any(|(key, value)| {
        key == "name" && matches!(value, Value::Text(text) if text == "Updated NFT")
    }));

    assert!(updated_token_metadata.iter().any(|(key, value)| {
        key == "level" && matches!(value, Value::Nat(n) if n == &Nat::from(10u64))
    }));

    assert!(updated_token_metadata.iter().any(|(key, value)| {
        key == "new_attribute" && matches!(value, Value::Text(text) if text == "New value")
    }));

    assert!(updated_token_metadata.iter().any(|(key, value)| {
        key == "power" && matches!(value, Value::Int(n) if n == &candid::Int::from(100))
    }));
}

#[test]
fn test_icrc7_balance_of_comprehensive() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();

    let balance = |pic: &PocketIc, owner: Principal| {
        icrc7_balance_of(pic, controller, collection_canister_id, &vec![account(owner)])[0].clone()
    };

    // Check initial balances
    assert_eq!(balance(pic, nft_owner1), Nat::from(0u64));
    assert_eq!(balance(pic, nft_owner2), Nat::from(0u64));
    assert_eq!(balance(pic, nft_owner3), Nat::from(0u64));

    // Mint NFT for nft_owner1
    let token_id = mint_nft(
        pic,
        account(nft_owner1),
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    assert_eq!(balance(pic, nft_owner1), Nat::from(1u64));
    assert_eq!(balance(pic, nft_owner2), Nat::from(0u64));

    // Test icrc7_transfer from nft_owner1 to nft_owner2
    let current_time = pic.get_time().as_nanos_since_unix_epoch();
    let result = transfer_one(
        pic,
        nft_owner1,
        collection_canister_id,
        &token_id,
        nft_owner2,
        Some(current_time),
    );
    assert_eq!(result, Ok(Nat::from(2u64)));

    assert_eq!(balance(pic, nft_owner1), Nat::from(0u64));
    assert_eq!(balance(pic, nft_owner2), Nat::from(1u64));

    // Test icrc37_transfer_from from nft_owner2 to nft_owner3
    // First approve nft_owner1 to transfer on behalf of nft_owner2
    let approval_info = core_nft_common::types::icrc37::ApprovalInfo {
        spender: account(nft_owner1),
        from_subaccount: None,
        expires_at: None,
        memo: None,
        created_at_time: current_time,
    };

    let approve_args = vec![
        core_nft_common::types::icrc37::icrc37_approve_tokens::ApproveTokenArg {
            token_id: token_id.clone(),
            approval_info,
        },
    ];

    let approve_response = crate::client::core_nft::icrc37_approve_tokens(
        pic,
        nft_owner2,
        collection_canister_id,
        &approve_args,
    );
    assert!(approve_response.is_ok(), "{:?}", approve_response);

    // Now transfer using icrc37_transfer_from
    let transfer_from_args = vec![
        core_nft_common::types::icrc37::icrc37_transfer_from::TransferFromArg {
            spender_subaccount: None,
            from: account(nft_owner2),
            to: account(nft_owner3),
            token_id: token_id.clone(),
            memo: None,
            created_at_time: Some(current_time),
        },
    ];

    let transfer_from_response = crate::client::core_nft::icrc37_transfer_from(
        pic,
        nft_owner1,
        collection_canister_id,
        &transfer_from_args,
    );

    let results = transfer_from_response.expect("icrc37_transfer_from");
    assert!(
        matches!(
            results[0],
            Some(core_nft_common::types::icrc37::icrc37_transfer_from::TransferFromResult::Ok(_))
        ),
        "{:?}",
        results
    );

    // Check balances after icrc37_transfer_from
    assert_eq!(balance(pic, nft_owner1), Nat::from(0u64));
    assert_eq!(balance(pic, nft_owner2), Nat::from(0u64));
    assert_eq!(balance(pic, nft_owner3), Nat::from(1u64));

    // Verify total supply remains the same
    let total_supply = icrc7_total_supply(pic, controller, collection_canister_id, &());
    assert_eq!(total_supply, Nat::from(1u64));
}
