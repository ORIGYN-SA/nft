use crate::client::core_nft::{
    icrc3_get_archives, icrc3_get_blocks, icrc3_get_tip_certificate, icrc7_transfer,
};
use crate::utils::mint_nft;
use candid::{Nat, Principal};
use core_nft_common::types::icrc7;
use icrc_ledger_types::icrc::generic_value::ICRC3Value as Icrc3Value;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc3::blocks::{GetBlocksRequest, GetBlocksResult};
use pocket_ic::PocketIc;

use crate::core_suite::setup::default_test_setup;
use crate::core_suite::setup::setup::TestEnv;

fn get_blocks(
    pic: &PocketIc,
    controller: Principal,
    collection_canister_id: Principal,
    start: u64,
    length: u64,
) -> GetBlocksResult {
    icrc3_get_blocks(
        pic,
        controller,
        collection_canister_id,
        &vec![GetBlocksRequest {
            start: Nat::from(start),
            length: Nat::from(length),
        }],
    )
}

fn assert_btype(blocks: &GetBlocksResult, index: usize, expected: &str) {
    match &blocks.blocks[index].block {
        Icrc3Value::Map(map) => assert_eq!(
            map.get("btype"),
            Some(&Icrc3Value::Text(expected.to_string())),
            "Block {} is not a {} block",
            index,
            expected
        ),
        _ => panic!("Block {} is not a map", index),
    }
}

/// The log and its tip certificate through five mints and three transfers,
/// with a range past the tip along the way.
#[test]
fn test_icrc3_get_blocks_after_multiple_operations() {
    let mut test_env: TestEnv = default_test_setup();

    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    // Mint multiple NFTs
    let token_ids: Vec<Nat> = (0..5)
        .map(|i| {
            mint_nft(
                pic,
                Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                controller,
                collection_canister_id,
                vec![("name".to_string(), Icrc3Value::Text(format!("test{}", i)))],
            )
            .unwrap_or_else(|e| panic!("Error minting NFT {}: {:?}", i, e))
        })
        .collect();

    let blocks = get_blocks(pic, controller, collection_canister_id, 0, 10);

    // All blocks should be available directly from the canister (no archiving)
    assert_eq!(blocks.log_length, Nat::from(5u64));
    assert_eq!(
        blocks.archived_blocks.len(),
        0,
        "No blocks should be archived"
    );
    assert_eq!(blocks.blocks.len(), 5, "Should have 5 mint blocks");
    for i in 0..5 {
        assert_btype(&blocks, i, "7mint");
    }

    let out_of_bounds = get_blocks(pic, controller, collection_canister_id, 100, 10);
    assert!(
        out_of_bounds.blocks.is_empty(),
        "Should return empty blocks for out-of-bounds range"
    );

    let certificate = icrc3_get_tip_certificate(pic, controller, collection_canister_id, &());
    assert!(
        !certificate.certificate.iter().all(|&x| x == 0),
        "Tip certificate should contain non-zero bytes"
    );
    assert!(
        !certificate.hash_tree.iter().all(|&x| x == 0),
        "Hash tree should contain non-zero bytes"
    );

    let certificate_2 = icrc3_get_tip_certificate(pic, controller, collection_canister_id, &());
    assert_eq!(
        certificate.certificate, certificate_2.certificate,
        "Certificate should be the same"
    );
    assert_eq!(
        certificate.hash_tree, certificate_2.hash_tree,
        "Hash tree should be the same"
    );

    // Transfer some of the NFTs
    for (i, token_id) in token_ids.iter().take(3).enumerate() {
        let transfer_args = icrc7::TransferArg {
            to: Account {
                owner: nft_owner2,
                subaccount: None,
            },
            token_id: token_id.clone(),
            memo: None,
            from_subaccount: None,
            created_at_time: None,
        };

        let transfer_response = icrc7_transfer(
            pic,
            nft_owner1,
            collection_canister_id,
            &vec![transfer_args],
        );

        assert!(
            transfer_response[0].is_some() && transfer_response[0].as_ref().unwrap().is_ok(),
            "Failed to transfer NFT {}: {:?}",
            i,
            transfer_response
        );
    }

    // Verify transaction logs contain all operations
    let blocks = get_blocks(pic, controller, collection_canister_id, 0, 10);

    // Should have 5 mint operations + 3 transfer operations = 8 blocks
    // All blocks should be available directly (no archiving)
    assert_eq!(
        blocks.log_length,
        Nat::from(8u64),
        "Expected log_length of 8, got {}",
        blocks.log_length
    );
    assert_eq!(
        blocks.archived_blocks.len(),
        0,
        "No blocks should be archived, got {}",
        blocks.archived_blocks.len()
    );
    // With nothing archived the collection has no archive canister to list.
    let archives = icrc3_get_archives(pic, controller, collection_canister_id, &());
    assert!(
        archives.is_empty(),
        "no archive canister should exist yet, got {archives:?}"
    );
    assert_eq!(
        blocks.blocks.len(),
        8,
        "Expected 8 blocks (5 mints + 3 transfers), got {}",
        blocks.blocks.len()
    );
    for i in 0..5 {
        assert_btype(&blocks, i, "7mint");
    }
    for i in 5..8 {
        assert_btype(&blocks, i, "7xfer");
    }

    let new_certificate = icrc3_get_tip_certificate(pic, controller, collection_canister_id, &());
    assert_ne!(
        certificate.certificate, new_certificate.certificate,
        "Certificate should change after transfer"
    );
    assert_ne!(
        certificate.hash_tree, new_certificate.hash_tree,
        "Hash tree should change after transfer"
    );
}
