use crate::client::core_nft::{
    icrc37_approve_collection, icrc37_approve_tokens, icrc37_is_approved,
    icrc37_max_approvals_per_token_or_collection, icrc37_max_revoke_approvals,
    icrc37_revoke_collection_approvals, icrc37_revoke_token_approvals, icrc37_transfer_from,
    icrc7_owner_of, icrc7_transfer,
};
use crate::core_suite::setup::default_test_setup;
use crate::core_suite::setup::setup::{TestEnv, MINUTE_IN_MS};
use crate::core_suite::setup::setup_core::upgrade_core_canister;
use crate::utils::create_default_metadata;
use crate::utils::random_principal;
use crate::utils::{mint_nft, tick_n_blocks};
use bity_ic_types::BuildVersion;
use candid::{Encode, Nat};
use core_nft_api::lifecycle::Args;
use core_nft_api::post_upgrade::UpgradeArgs;
use core_nft_common::icrc37_approve_tokens::ApproveTokenResult;
use core_nft_common::types::icrc37;
use core_nft_common::types::icrc7;
use pocket_ic::PocketIc;
use icrc_ledger_types::icrc1::account::Account;
use serde_bytes::ByteBuf;
use std::time::Duration;

#[test]
fn test_icrc37_transfer_from_multiple_approvals_sequential_transfers() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();

    // Mint a token and approve it for multiple accounts
    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            // Approve for nft_owner2
            let approval_info_2 = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            // Approve for nft_owner3
            let approval_info_3 = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let approve_args = vec![
                icrc37::icrc37_approve_tokens::ApproveTokenArg {
                    token_id: token_id.clone(),
                    approval_info: approval_info_2.clone(),
                },
                icrc37::icrc37_approve_tokens::ApproveTokenArg {
                    token_id: token_id.clone(),
                    approval_info: approval_info_3.clone(),
                },
            ];

            let _ = icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);

            // Try a transfer using nft_owner4, approved by no one (should fail)
            let nft_owner4 = random_principal();
            let transfer_args_0 = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner4,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let results_0 =
                icrc37_transfer_from(pic, nft_owner4, collection_canister_id, &transfer_args_0)
                    .expect("icrc37_transfer_from");
            assert!(
                matches!(
                    results_0[0],
                    Some(icrc37::icrc37_transfer_from::TransferFromResult::Err(
                        icrc37::icrc37_transfer_from::TransferFromError::Unauthorized
                    ))
                ),
                "{:?}",
                results_0[0]
            );

            // Verify the token is still owned by nft_owner1
            let owner_of_0 = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of_0[0],
                Some(Account {
                    owner: nft_owner1,
                    subaccount: None
                })
            );

            // The two-spender approve and the attempt above made three of the
            // five calls the token allows per 60 ms.
            pic.advance_time(PAST_THE_RATE_WINDOW);

            // First transfer using nft_owner2 (authorized)
            let transfer_args_1 = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let transfer_response_1 =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args_1);

            assert!(transfer_response_1.is_ok());
            let results_1 = transfer_response_1.unwrap();
            assert!(results_1[0].is_some());
            match results_1[0].as_ref().unwrap() {
                icrc37::icrc37_transfer_from::TransferFromResult::Ok(_) => assert!(true),
                icrc37::icrc37_transfer_from::TransferFromResult::Err(_) => assert!(false),
            }

            // Verify the token is now owned by nft_owner2
            let owner_of_1 = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of_1[0],
                Some(Account {
                    owner: nft_owner2,
                    subaccount: None
                })
            );

            // Try second transfer using nft_owner3 (should fail as token is now owned by nft_owner2)
            let transfer_args_2 = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let transfer_response_2 =
                icrc37_transfer_from(pic, nft_owner3, collection_canister_id, &transfer_args_2);

            assert!(transfer_response_2.is_ok());
            let results_2 = transfer_response_2.unwrap();
            assert!(
                matches!(
                    results_2[0],
                    Some(icrc37::icrc37_transfer_from::TransferFromResult::Err(
                        icrc37::icrc37_transfer_from::TransferFromError::Unauthorized
                    ))
                ),
                "{:?}",
                results_2[0]
            );

            // Verify the token is still owned by nft_owner2
            let owner_of_2 = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of_2[0],
                Some(Account {
                    owner: nft_owner2,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

/// The approvals given on `token_id`.
fn token_approvals(
    pic: &PocketIc,
    caller: candid::Principal,
    collection: candid::Principal,
    token_id: &Nat,
) -> core_nft_common::types::icrc37::icrc37_get_token_approvals::Response {
    crate::client::pocket::unwrap_response(pic.query_call(
        collection,
        caller,
        "icrc37_get_token_approvals",
        Encode!(token_id, &(), &()).unwrap(),
    ))
}

/// The collection approvals `holder` has given.
fn collection_approvals(
    pic: &PocketIc,
    caller: candid::Principal,
    collection: candid::Principal,
    holder: candid::Principal,
) -> core_nft_common::types::icrc37::icrc37_get_collection_approvals::Response {
    crate::client::pocket::unwrap_response(pic.query_call(
        collection,
        caller,
        "icrc37_get_collection_approvals",
        Encode!(
            &Account {
                owner: holder,
                subaccount: None,
            },
            &(),
            &()
        )
        .unwrap(),
    ))
}

/// Calls on one token id are limited to 5 per 60 ms, and so are collection
/// approve and revoke calls, which all count against token id 0. Moving the
/// clock this far after each call keeps a run of calls under the limit.
const PAST_THE_RATE_WINDOW: Duration = Duration::from_millis(61);

#[test]
fn test_icrc37_approval_and_revoke_limits() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        ..
    } = test_env;

    assert_eq!(
        icrc37_max_approvals_per_token_or_collection(pic, controller, collection_canister_id, &()),
        Some(Nat::from(10u64))
    );
    assert_eq!(
        icrc37_max_revoke_approvals(pic, controller, collection_canister_id, &()),
        Some(Nat::from(10u64))
    );
    let max_approvals = 10;

    // Token approvals: nft_owner1 approves spenders on its token up to the
    // limit, then one more.
    let token_id = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    for i in 0..=max_approvals {
        let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
        let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
            token_id: token_id.clone(),
            approval_info: icrc37::ApprovalInfo {
                spender: Account {
                    owner: random_principal(),
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time,
            },
        }];

        let approve_results =
            icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args)
                .expect("icrc37_approve_tokens");
        pic.advance_time(PAST_THE_RATE_WINDOW);

        match approve_results[0].as_ref().expect("one result") {
            ApproveTokenResult::Ok(_) => {
                assert!(i < max_approvals, "the approval past the limit was accepted")
            }
            ApproveTokenResult::Err(error) => {
                assert_eq!(i, max_approvals, "approval {} was refused: {:?}", i, error);
                assert!(
                    format!("{:?}", error).contains("Maximum approvals per token exceeded"),
                    "{:?}",
                    error
                );
            }
        }
    }

    let approvals = token_approvals(pic, controller, collection_canister_id, &token_id);
    assert_eq!(approvals.len(), max_approvals);

    for approval in approvals.iter() {
        let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
        let revoke_args = vec![
            icrc37::icrc37_revoke_token_approvals::RevokeTokenApprovalArg {
                spender: Some(approval.approval_info.spender.clone()),
                from_subaccount: None,
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(created_at_time),
            },
        ];

        let results =
            icrc37_revoke_token_approvals(pic, nft_owner1, collection_canister_id, &revoke_args)
                .expect("icrc37_revoke_token_approvals");
        pic.advance_time(PAST_THE_RATE_WINDOW);

        assert_eq!(results.len(), 1);
        assert!(
            matches!(
                results[0],
                Some(icrc37::icrc37_revoke_token_approvals::RevokeTokenApprovalResponse::Ok(_))
            ),
            "{:?}",
            results[0]
        );
    }

    assert!(token_approvals(pic, controller, collection_canister_id, &token_id).is_empty());

    // Collection approvals: the controller, holding a token of its own,
    // approves spenders up to the limit, then one more.
    mint_nft(
        pic,
        Account {
            owner: controller,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    for i in 0..=max_approvals {
        let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
        let approve_args = vec![icrc37::icrc37_approve_collection::ApproveCollectionArg {
            approval_info: icrc37::ApprovalInfo {
                spender: Account {
                    owner: random_principal(),
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time,
            },
        }];

        let approve_results =
            icrc37_approve_collection(pic, controller, collection_canister_id, &approve_args)
                .expect("icrc37_approve_collection");
        pic.advance_time(PAST_THE_RATE_WINDOW);

        match approve_results[0].as_ref().expect("one result") {
            icrc37::icrc37_approve_collection::ApproveCollectionResult::Ok(_) => {
                assert!(i < max_approvals, "the approval past the limit was accepted")
            }
            icrc37::icrc37_approve_collection::ApproveCollectionResult::Err(error) => {
                assert_eq!(i, max_approvals, "approval {} was refused: {:?}", i, error);
                assert!(
                    format!("{:?}", error).contains("Maximum approvals per collection exceeded"),
                    "{:?}",
                    error
                );
            }
        }
    }

    let approvals = collection_approvals(pic, controller, collection_canister_id, controller);
    assert_eq!(approvals.len(), max_approvals);

    for approval in approvals.iter() {
        let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
        let revoke_args = vec![
            icrc37::icrc37_revoke_collection_approvals::RevokeCollectionApprovalArg {
                spender: Some(approval.approval_info.spender.clone()),
                from_subaccount: None,
                memo: None,
                created_at_time: Some(created_at_time),
            },
        ];

        let results = icrc37_revoke_collection_approvals(
            pic,
            controller,
            collection_canister_id,
            &revoke_args,
        )
        .expect("icrc37_revoke_collection_approvals");
        pic.advance_time(PAST_THE_RATE_WINDOW);

        assert_eq!(results.len(), 1);
        assert!(
            matches!(
                results[0],
                Some(icrc37::icrc37_revoke_collection_approvals::RevokeCollectionApprovalResult::Ok(_))
            ),
            "{:?}",
            results[0]
        );
    }

    assert!(collection_approvals(pic, controller, collection_canister_id, controller).is_empty());
}

#[test]
fn test_icrc37_approve_collection_with_nft() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    // Mint a token for nft_owner1
    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            // Approve collection for nft_owner2
            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let approve_args = vec![icrc37::icrc37_approve_collection::ApproveCollectionArg {
                approval_info: approval_info.clone(),
            }];

            let approve_response =
                icrc37_approve_collection(pic, nft_owner1, collection_canister_id, &approve_args);

            assert!(approve_response.is_ok());
            let results = approve_response.unwrap();
            assert!(results[0].is_some());
            match results[0].as_ref().unwrap() {
                icrc37::icrc37_approve_collection::ApproveCollectionResult::Ok(_) => assert!(true),
                icrc37::icrc37_approve_collection::ApproveCollectionResult::Err(_) => {
                    assert!(false)
                }
            }

            // Verify the collection approval exists
            let approvals: core_nft_common::types::icrc37::icrc37_get_collection_approvals::Response =
                crate::client::pocket::unwrap_response(
                    pic.query_call(
                        collection_canister_id,
                        controller,
                        "icrc37_get_collection_approvals",
                        Encode!(
                            &Account {
                                owner: nft_owner1,
                                subaccount: None,
                            },
                            &(),
                            &()
                        )
                        .unwrap(),
                    ),
                );

            assert!(!approvals.is_empty());
            assert_eq!(approvals[0].approval_info.spender.owner, nft_owner2);

            // Try to transfer the NFT using the collection approval
            let transfer_args = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let transfer_response =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args);

            assert!(transfer_response.is_ok());
            let results = transfer_response.unwrap();
            assert!(results[0].is_some());
            match results[0].as_ref().unwrap() {
                icrc37::icrc37_transfer_from::TransferFromResult::Ok(_) => assert!(true),
                icrc37::icrc37_transfer_from::TransferFromResult::Err(_) => assert!(false),
            }

            // Verify the token is now owned by nft_owner2
            let owner_of = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of[0],
                Some(Account {
                    owner: nft_owner2,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

/// `holder` approves `spender` for `token_id` and for its whole collection.
fn approve_token_and_collection(
    pic: &mut PocketIc,
    collection: candid::Principal,
    holder: candid::Principal,
    spender: candid::Principal,
    token_id: &Nat,
) {
    let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
    let approval_info = icrc37::ApprovalInfo {
        spender: Account {
            owner: spender,
            subaccount: None,
        },
        from_subaccount: None,
        expires_at: None,
        memo: None,
        created_at_time,
    };

    let token_approved = icrc37_approve_tokens(
        pic,
        holder,
        collection,
        &vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
            token_id: token_id.clone(),
            approval_info: approval_info.clone(),
        }],
    )
    .expect("approve the token");
    assert!(
        matches!(token_approved[0], Some(ApproveTokenResult::Ok(_))),
        "{:?}",
        token_approved[0]
    );

    let collection_approved = icrc37_approve_collection(
        pic,
        holder,
        collection,
        &vec![icrc37::icrc37_approve_collection::ApproveCollectionArg { approval_info }],
    )
    .expect("approve the collection");
    assert!(
        matches!(
            collection_approved[0],
            Some(icrc37::icrc37_approve_collection::ApproveCollectionResult::Ok(_))
        ),
        "{:?}",
        collection_approved[0]
    );
}

#[test]
fn test_icrc37_approvals_reset_after_transfer() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    // A collection approval goes only when its holder has no token left, so
    // each section has a holder of its own, owning that one token.

    // The spender takes the token, then moves it on as its owner.
    let nft_owner3 = random_principal();
    let token_id = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");
    approve_token_and_collection(pic, collection_canister_id, nft_owner1, nft_owner2, &token_id);

    let taken = transfer_from(pic, collection_canister_id, nft_owner2, nft_owner1, nft_owner2, &token_id);
    assert!(
        matches!(taken, icrc37::icrc37_transfer_from::TransferFromResult::Ok(_)),
        "{:?}",
        taken
    );
    assert_eq!(
        icrc7_owner_of(pic, controller, collection_canister_id, &vec![token_id.clone()])[0],
        Some(Account {
            owner: nft_owner2,
            subaccount: None
        })
    );

    let moved = transfer_from(pic, collection_canister_id, nft_owner2, nft_owner2, nft_owner3, &token_id);
    assert!(
        matches!(moved, icrc37::icrc37_transfer_from::TransferFromResult::Ok(_)),
        "{:?}",
        moved
    );
    assert_eq!(
        icrc7_owner_of(pic, controller, collection_canister_id, &vec![token_id.clone()])[0],
        Some(Account {
            owner: nft_owner3,
            subaccount: None
        })
    );
    assert!(token_approvals(pic, controller, collection_canister_id, &token_id).is_empty());

    // The spender moves the token to a third account, and its approvals do
    // not follow the token there.
    let holder = random_principal();
    let new_owner = random_principal();
    let nft_owner4 = random_principal();
    let token_id = mint_nft(
        pic,
        Account {
            owner: holder,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");
    approve_token_and_collection(pic, collection_canister_id, holder, nft_owner2, &token_id);

    let moved = transfer_from(pic, collection_canister_id, nft_owner2, holder, new_owner, &token_id);
    assert!(
        matches!(moved, icrc37::icrc37_transfer_from::TransferFromResult::Ok(_)),
        "{:?}",
        moved
    );
    assert_eq!(
        icrc7_owner_of(pic, controller, collection_canister_id, &vec![token_id.clone()])[0],
        Some(Account {
            owner: new_owner,
            subaccount: None
        })
    );

    let refused = transfer_from(pic, collection_canister_id, nft_owner2, new_owner, nft_owner4, &token_id);
    assert!(
        matches!(
            refused,
            icrc37::icrc37_transfer_from::TransferFromResult::Err(
                icrc37::icrc37_transfer_from::TransferFromError::Unauthorized
            )
        ),
        "{:?}",
        refused
    );
    assert_eq!(
        icrc7_owner_of(pic, controller, collection_canister_id, &vec![token_id.clone()])[0],
        Some(Account {
            owner: new_owner,
            subaccount: None
        })
    );
    assert!(token_approvals(pic, controller, collection_canister_id, &token_id).is_empty());
    assert!(collection_approvals(pic, controller, collection_canister_id, holder).is_empty());
}

#[test]
fn test_icrc37_approve_and_revoke_before_transfer() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();

    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: approval_info.clone(),
            }];

            let approve_response =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
            println!("approve_response: {:?}", approve_response);
            assert!(matches!(
                approve_response.expect("icrc37_approve_tokens")[0],
                Some(ApproveTokenResult::Ok(_))
            ));
            assert!(is_approved(
                pic,
                controller,
                collection_canister_id,
                nft_owner2,
                &token_id
            ));

            let revoke_args = vec![
                icrc37::icrc37_revoke_token_approvals::RevokeTokenApprovalArg {
                    spender: Some(Account {
                        owner: nft_owner2,
                        subaccount: None,
                    }),
                    from_subaccount: None,
                    token_id: token_id.clone(),
                    memo: None,
                    created_at_time: Some(current_time),
                },
            ];

            let revoke_response = icrc37_revoke_token_approvals(
                pic,
                nft_owner1,
                collection_canister_id,
                &revoke_args,
            );
            println!("revoke_response: {:?}", revoke_response);
            assert!(matches!(
                revoke_response.expect("icrc37_revoke_token_approvals")[0],
                Some(icrc37::icrc37_revoke_token_approvals::RevokeTokenApprovalResponse::Ok(_))
            ));
            assert!(!is_approved(
                pic,
                controller,
                collection_canister_id,
                nft_owner2,
                &token_id
            ));

            let transfer_args = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let transfer_response =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args);
            assert!(transfer_response.is_ok());
            println!("transfer_response: {:?}", transfer_response);
            let results = transfer_response.unwrap();
            assert!(matches!(
                results[0],
                Some(icrc37::icrc37_transfer_from::TransferFromResult::Err(
                    icrc37::icrc37_transfer_from::TransferFromError::Unauthorized
                ))
            ));

            // Verify the token is still owned by nft_owner1
            let owner_of = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of[0],
                Some(Account {
                    owner: nft_owner1,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

#[test]
fn test_icrc37_approve_with_expiration() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();

    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            // Approve token for nft_owner2 with expiration in 1 minute
            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: Some(current_time + MINUTE_IN_MS as u64 * 1_000_000),
                memo: None,
                created_at_time: current_time,
            };

            let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: approval_info.clone(),
            }];

            let approve_response =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
            assert!(matches!(
                approve_response.expect("icrc37_approve_tokens")[0],
                Some(ApproveTokenResult::Ok(_))
            ));

            // Advance time by 2 minutes
            pic.advance_time(Duration::from_millis(MINUTE_IN_MS * 2));

            // Try to transfer using nft_owner2 (should fail as approval has expired)
            let transfer_args = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                // A time from before the advance would be refused as too old.
                created_at_time: Some(pic.get_time().as_nanos_since_unix_epoch()),
            }];

            let transfer_response =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args);
            assert!(transfer_response.is_ok());
            let results = transfer_response.unwrap();
            assert!(
                matches!(
                    results[0],
                    Some(icrc37::icrc37_transfer_from::TransferFromResult::Err(
                        icrc37::icrc37_transfer_from::TransferFromError::Unauthorized
                    ))
                ),
                "{:?}",
                results[0]
            );

            // Verify the token is still owned by nft_owner1
            let owner_of = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of[0],
                Some(Account {
                    owner: nft_owner1,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

#[test]
fn test_icrc37_approve_with_subaccount() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();
    let subaccount = Some([1u8; 32]);

    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount,
                },
                from_subaccount: subaccount,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: approval_info.clone(),
            }];

            let approve_response =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
            assert!(approve_response.is_ok());

            let transfer_args = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: subaccount,
                from: Account {
                    owner: nft_owner1,
                    subaccount,
                },
                to: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let transfer_response =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args);
            assert!(transfer_response.is_ok());
            let results = transfer_response.unwrap();
            assert!(results[0].is_some());
            match results[0].as_ref().unwrap() {
                icrc37::icrc37_transfer_from::TransferFromResult::Ok(_) => assert!(true),
                icrc37::icrc37_transfer_from::TransferFromResult::Err(_) => assert!(false),
            }

            let owner_of = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of[0],
                Some(Account {
                    owner: nft_owner3,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

#[test]
fn test_icrc37_approve_with_memo() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();
    let memo = vec![1, 2, 3, 4];

    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: Some(ByteBuf::from(memo.clone())),
                created_at_time: current_time,
            };

            let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: approval_info.clone(),
            }];

            let approve_response =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
            assert!(approve_response.is_ok());

            let transfer_args = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: Some(ByteBuf::from(memo.clone())),
                created_at_time: Some(current_time),
            }];

            let transfer_response =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args);
            assert!(transfer_response.is_ok());
            let results = transfer_response.unwrap();
            assert!(results[0].is_some());
            match results[0].as_ref().unwrap() {
                icrc37::icrc37_transfer_from::TransferFromResult::Ok(_) => assert!(true),
                icrc37::icrc37_transfer_from::TransferFromResult::Err(_) => assert!(false),
            }

            let owner_of = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of[0],
                Some(Account {
                    owner: nft_owner3,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

#[test]
fn test_icrc37_approvals_persistence_after_upgrade() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    let nft_owner3 = random_principal();

    // Mint a token for nft_owner1
    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();

            // Approve token for nft_owner2
            let token_approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let token_approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: token_approval_info.clone(),
            }];

            let token_approve_response =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &token_approve_args);
            assert!(token_approve_response.is_ok());

            // Approve collection for nft_owner2
            let collection_approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let collection_approve_args =
                vec![icrc37::icrc37_approve_collection::ApproveCollectionArg {
                    approval_info: collection_approval_info.clone(),
                }];

            let collection_approve_response = icrc37_approve_collection(
                pic,
                nft_owner1,
                collection_canister_id,
                &collection_approve_args,
            );
            assert!(collection_approve_response.is_ok());

            // Verify approvals exist before upgrade
            let token_approvals_before: core_nft_common::types::icrc37::icrc37_get_token_approvals::Response =
                crate::client::pocket::unwrap_response(pic.query_call(
                    collection_canister_id,
                    controller,
                    "icrc37_get_token_approvals",
                    Encode!(&token_id.clone(), &(), &()).unwrap(),
                ));

            assert!(!token_approvals_before.is_empty());
            assert_eq!(
                token_approvals_before[0].approval_info.spender.owner,
                nft_owner2
            );

            let collection_approvals_before: core_nft_common::types::icrc37::icrc37_get_collection_approvals::Response =
                crate::client::pocket::unwrap_response(
                    pic.query_call(
                        collection_canister_id,
                        controller,
                        "icrc37_get_collection_approvals",
                        Encode!(
                            &Account {
                                owner: nft_owner1,
                                subaccount: None,
                            },
                            &(),
                            &()
                        )
                        .unwrap(),
                    ),
                );

            assert!(!collection_approvals_before.is_empty());
            assert_eq!(
                collection_approvals_before[0].approval_info.spender.owner,
                nft_owner2
            );

            // Perform canister upgrade (simulate by calling a method that triggers state changes)
            pic.advance_time(Duration::from_secs(1));
            tick_n_blocks(pic, 10);

            let storage_upgrade_args = Args::Upgrade(UpgradeArgs {
                version: BuildVersion::min(),
                commit_hash: "commit_hash 2".to_string(),
                vetkd_key_name: None,
                vetkd_context: None,
                base_url: None,
                storage_cycles: None,
            });

            upgrade_core_canister(
                pic,
                collection_canister_id,
                storage_upgrade_args,
                controller,
            );

            // Verify approvals still exist after upgrade
            let token_approvals_after: core_nft_common::types::icrc37::icrc37_get_token_approvals::Response =
                crate::client::pocket::unwrap_response(pic.query_call(
                    collection_canister_id,
                    controller,
                    "icrc37_get_token_approvals",
                    Encode!(&token_id.clone(), &(), &()).unwrap(),
                ));

            assert!(!token_approvals_after.is_empty());
            assert_eq!(
                token_approvals_after[0].approval_info.spender.owner,
                nft_owner2
            );
            assert_eq!(token_approvals_after.len(), token_approvals_before.len());

            let collection_approvals_after: core_nft_common::types::icrc37::icrc37_get_collection_approvals::Response =
                crate::client::pocket::unwrap_response(
                    pic.query_call(
                        collection_canister_id,
                        controller,
                        "icrc37_get_collection_approvals",
                        Encode!(
                            &Account {
                                owner: nft_owner1,
                                subaccount: None,
                            },
                            &(),
                            &()
                        )
                        .unwrap(),
                    ),
                );

            assert!(!collection_approvals_after.is_empty());
            assert_eq!(
                collection_approvals_after[0].approval_info.spender.owner,
                nft_owner2
            );
            assert_eq!(
                collection_approvals_after.len(),
                collection_approvals_before.len()
            );

            // Verify that the approvals still work after upgrade
            let is_approved = icrc37_is_approved(
                pic,
                controller,
                collection_canister_id,
                &vec![icrc37::icrc37_is_approved::IsApprovedArg {
                    spender: Account {
                        owner: nft_owner2,
                        subaccount: None,
                    },
                    from_subaccount: None,
                    token_id: token_id.clone(),
                }],
            );

            assert_eq!(is_approved[0], true);

            // Test that transfer still works after upgrade
            let transfer_args = vec![icrc37::icrc37_transfer_from::TransferFromArg {
                spender_subaccount: None,
                from: Account {
                    owner: nft_owner1,
                    subaccount: None,
                },
                to: Account {
                    owner: nft_owner3,
                    subaccount: None,
                },
                token_id: token_id.clone(),
                memo: None,
                created_at_time: Some(current_time),
            }];

            let transfer_response =
                icrc37_transfer_from(pic, nft_owner2, collection_canister_id, &transfer_args);
            assert!(transfer_response.is_ok());
            let results = transfer_response.unwrap();
            assert!(results[0].is_some());
            match results[0].as_ref().unwrap() {
                icrc37::icrc37_transfer_from::TransferFromResult::Ok(_) => assert!(true),
                icrc37::icrc37_transfer_from::TransferFromResult::Err(_) => assert!(false),
            }

            // Verify the token was transferred successfully
            let owner_of = icrc7_owner_of(
                pic,
                controller,
                collection_canister_id,
                &vec![token_id.clone()],
            );

            assert_eq!(
                owner_of[0],
                Some(Account {
                    owner: nft_owner3,
                    subaccount: None
                })
            );
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

#[test]
fn test_icrc37_approve_tokens_sliding_window_rate_limit() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;

    // Mint a token for nft_owner1
    let mint_return = mint_nft(
        pic,
        Account {
            owner: nft_owner1,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    );

    match mint_return {
        Ok(token_id) => {
            let current_time = pic.get_time().as_nanos_since_unix_epoch();
            let max_calls = 5; // SLIDING_WINDOW_CALLS

            // Make calls up to the limit
            for i in 0..max_calls {
                let approval_info = icrc37::ApprovalInfo {
                    spender: Account {
                        owner: nft_owner2,
                        subaccount: None,
                    },
                    from_subaccount: None,
                    expires_at: None,
                    memo: None,
                    created_at_time: current_time,
                };

                let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                    token_id: token_id.clone(),
                    approval_info: approval_info.clone(),
                }];

                let result =
                    icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
                match result.unwrap()[0].as_ref().unwrap() {
                    ApproveTokenResult::Ok(result) => {
                        println!("Approval {} successful: {:?}", i, result);
                    }
                    ApproveTokenResult::Err(error) => {
                        if format!("{:?}", error).contains("Rate limit exceeded") {
                            println!("Approval {} failed: {:?}", i, error);
                            panic!("Should not fail before rate limit");
                        } else {
                        }
                    }
                }

                // Advance time slightly between calls to ensure they're recorded
                pic.advance_time(Duration::from_nanos(1_000));
            }

            // Try one more call - this should fail due to rate limiting
            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: current_time,
            };

            let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: approval_info.clone(),
            }];

            let result =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
            match result.unwrap()[0].as_ref().unwrap() {
                ApproveTokenResult::Ok(result) => {
                    println!("Unexpected success after rate limit: {:?}", result);
                    panic!("Should have failed due to rate limiting");
                }
                ApproveTokenResult::Err(error) => {
                    if format!("{:?}", error).contains("Rate limit exceeded") {
                        // ok, expected to trap
                    } else {
                        println!("Unexpected error after window reset: {:?}", error);
                        panic!("Should succeed after rate limit window resets");
                    }
                }
            }

            // Advance time beyond the window duration
            pic.advance_time(PAST_THE_RATE_WINDOW);

            // Try another call - this should succeed again
            let approval_info = icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time: pic.get_time().as_nanos_since_unix_epoch(),
            };

            let approve_args = vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
                token_id: token_id.clone(),
                approval_info: approval_info.clone(),
            }];

            let result =
                icrc37_approve_tokens(pic, nft_owner1, collection_canister_id, &approve_args);
            match result.unwrap()[0].as_ref().unwrap() {
                ApproveTokenResult::Ok(result) => {
                    println!("Success after window reset: {:?}", result);
                }
                ApproveTokenResult::Err(error) => {
                    println!("Unexpected error after window reset: {:?}", error);
                    panic!("Should succeed after rate limit window resets");
                }
            }
        }
        Err(e) => {
            println!("Error minting NFT: {:?}", e);
            assert!(false);
        }
    }
}

/// Mints a token to `holder`, and has `holder` approve `spender` for the whole
/// collection, optionally for `expires_in` from the approval.
fn token_with_collection_approval(
    pic: &mut PocketIc,
    controller: candid::Principal,
    collection: candid::Principal,
    holder: candid::Principal,
    spender: candid::Principal,
    expires_in: Option<Duration>,
) -> Nat {
    let token_id = mint_nft(
        pic,
        Account {
            owner: holder,
            subaccount: None,
        },
        controller,
        collection,
        create_default_metadata(),
    )
    .expect("mint");

    let now = pic.get_time().as_nanos_since_unix_epoch();
    let approved = icrc37_approve_collection(
        pic,
        holder,
        collection,
        &vec![icrc37::icrc37_approve_collection::ApproveCollectionArg {
            approval_info: icrc37::ApprovalInfo {
                spender: Account {
                    owner: spender,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: expires_in.map(|duration| now + duration.as_nanos() as u64),
                memo: None,
                created_at_time: now,
            },
        }],
    )
    .expect("approve the collection");
    assert!(matches!(
        approved[0],
        Some(icrc37::icrc37_approve_collection::ApproveCollectionResult::Ok(_))
    ));
    token_id
}

fn is_approved(
    pic: &PocketIc,
    caller: candid::Principal,
    collection: candid::Principal,
    spender: candid::Principal,
    token_id: &Nat,
) -> bool {
    icrc37_is_approved(
        pic,
        caller,
        collection,
        &vec![icrc37::icrc37_is_approved::IsApprovedArg {
            spender: Account {
                owner: spender,
                subaccount: None,
            },
            from_subaccount: None,
            token_id: token_id.clone(),
        }],
    )[0]
}

/// `spender` moves `token_id` out of `from` to `to` with icrc37_transfer_from.
fn transfer_from(
    pic: &mut PocketIc,
    collection: candid::Principal,
    spender: candid::Principal,
    from: candid::Principal,
    to: candid::Principal,
    token_id: &Nat,
) -> icrc37::icrc37_transfer_from::TransferFromResult {
    let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
    let mut results = icrc37_transfer_from(
        pic,
        spender,
        collection,
        &vec![icrc37::icrc37_transfer_from::TransferFromArg {
            spender_subaccount: None,
            from: Account {
                owner: from,
                subaccount: None,
            },
            to: Account {
                owner: to,
                subaccount: None,
            },
            token_id: token_id.clone(),
            memo: None,
            created_at_time: Some(created_at_time),
        }],
    )
    .expect("icrc37_transfer_from");
    results.remove(0).expect("one result")
}

#[test]
fn test_icrc37_approvals_follow_the_holder() {
    let mut test_env: TestEnv = default_test_setup();
    let TestEnv {
        ref mut pic,
        collection_canister_id,
        controller,
        nft_owner1,
        nft_owner2,
    } = test_env;
    // Collection approvals are kept per holder, so each section below has a
    // holder of its own. nft_owner2 is the spender throughout.

    // is_approved reports a collection approval.
    let token_id = token_with_collection_approval(
        pic,
        controller,
        collection_canister_id,
        nft_owner1,
        nft_owner2,
        None,
    );
    assert!(is_approved(pic, controller, collection_canister_id, nft_owner2, &token_id));
    assert!(!is_approved(
        pic,
        controller,
        collection_canister_id,
        random_principal(),
        &token_id
    ));

    // is_approved ignores an expired collection approval.
    let token_id = token_with_collection_approval(
        pic,
        controller,
        collection_canister_id,
        random_principal(),
        nft_owner2,
        Some(Duration::from_secs(60)),
    );
    assert!(is_approved(pic, controller, collection_canister_id, nft_owner2, &token_id));

    pic.advance_time(Duration::from_secs(120));
    pic.tick();

    assert!(!is_approved(pic, controller, collection_canister_id, nft_owner2, &token_id));

    // is_approved drops a collection approval once the token moves.
    let holder = random_principal();
    let token_id = token_with_collection_approval(
        pic,
        controller,
        collection_canister_id,
        holder,
        nft_owner2,
        None,
    );

    let new_holder = random_principal();
    let transferred = icrc7_transfer(
        pic,
        holder,
        collection_canister_id,
        &vec![icrc7::TransferArg {
            to: Account {
                owner: new_holder,
                subaccount: None,
            },
            token_id: token_id.clone(),
            memo: None,
            from_subaccount: None,
            created_at_time: Some(pic.get_time().as_nanos_since_unix_epoch()),
        }],
    );
    assert!(transferred[0].as_ref().is_some_and(|result| result.is_ok()));

    assert!(!is_approved(pic, controller, collection_canister_id, nft_owner2, &token_id));

    // A token approval ends when the holder transfers the token.
    let holder = random_principal();
    let token_id = mint_nft(
        pic,
        Account {
            owner: holder,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");
    let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
    let approved = icrc37_approve_tokens(
        pic,
        holder,
        collection_canister_id,
        &vec![icrc37::icrc37_approve_tokens::ApproveTokenArg {
            token_id: token_id.clone(),
            approval_info: icrc37::ApprovalInfo {
                spender: Account {
                    owner: nft_owner2,
                    subaccount: None,
                },
                from_subaccount: None,
                expires_at: None,
                memo: None,
                created_at_time,
            },
        }],
    )
    .expect("approve the token");
    assert!(matches!(approved[0], Some(ApproveTokenResult::Ok(_))));

    let new_holder = random_principal();
    let created_at_time = pic.get_time().as_nanos_since_unix_epoch();
    let transferred = icrc7_transfer(
        pic,
        holder,
        collection_canister_id,
        &vec![icrc7::TransferArg {
            to: Account {
                owner: new_holder,
                subaccount: None,
            },
            token_id: token_id.clone(),
            memo: None,
            from_subaccount: None,
            created_at_time: Some(created_at_time),
        }],
    );
    assert!(transferred[0].as_ref().is_some_and(|result| result.is_ok()));

    assert!(!is_approved(pic, controller, collection_canister_id, nft_owner2, &token_id));
    let taken = transfer_from(
        pic,
        collection_canister_id,
        nft_owner2,
        new_holder,
        nft_owner2,
        &token_id,
    );
    assert!(
        matches!(
            taken,
            icrc37::icrc37_transfer_from::TransferFromResult::Err(
                icrc37::icrc37_transfer_from::TransferFromError::Unauthorized
            )
        ),
        "the earlier holder's spender took the token: {taken:?}"
    );

    // A collection approval survives moving one of the holder's tokens.
    let holder = random_principal();
    let first = token_with_collection_approval(
        pic,
        controller,
        collection_canister_id,
        holder,
        nft_owner2,
        None,
    );
    let second = mint_nft(
        pic,
        Account {
            owner: holder,
            subaccount: None,
        },
        controller,
        collection_canister_id,
        create_default_metadata(),
    )
    .expect("mint");

    let buyer = random_principal();
    let moved = transfer_from(pic, collection_canister_id, nft_owner2, holder, buyer, &first);
    assert!(
        matches!(moved, icrc37::icrc37_transfer_from::TransferFromResult::Ok(_)),
        "{moved:?}"
    );

    assert!(is_approved(pic, controller, collection_canister_id, nft_owner2, &second));
    let moved = transfer_from(pic, collection_canister_id, nft_owner2, holder, buyer, &second);
    assert!(
        matches!(moved, icrc37::icrc37_transfer_from::TransferFromResult::Ok(_)),
        "{moved:?}"
    );
}
