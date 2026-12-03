use self::setup::{TestEnv, TestEnvBuilder};
use bity_ic_types::BuildVersion;
use candid::{Nat, Principal};
use core_nft_api::lifecycle::init::{InitApprovalsArg, InitArgs};
use core_nft_common::types::permissions::{Permission, PermissionManager};
use core_nft_common::types::sub_canister::StorageCyclesConfig;
use std::collections::HashMap;

pub mod setup;
pub mod setup_core;

// Every setup below installs a collection with built-in storage, which keeps
// its files in its own stable memory, unless its name starts with `legacy_`.
//
// A storage-canister collection spawns a storage sub-canister on its first
// upload, and PocketIC compiles that wasm from scratch in every fresh instance.
// Only the tests about storage sub-canisters themselves (redirects, the fleet
// upgrade, cycles, splitting) and about collections installed before built-in
// storage existed should pay for that, so only they use a `legacy_` setup.

/// Supply capped at 10 tokens, 10 approvals per token or collection.
pub fn default_test_setup() -> TestEnv {
    build(default_init_args)
}

/// [`default_test_setup`] with no supply cap.
pub fn test_setup_no_limit() -> TestEnv {
    build(|controller| InitArgs {
        supply_cap: None,
        ..default_init_args(controller)
    })
}

/// [`test_setup_no_limit`] with atomic batch transfers.
pub fn test_setup_atomic_batch_transfers() -> TestEnv {
    build(|controller| InitArgs {
        supply_cap: None,
        atomic_batch_transfers: Some(true),
        ..default_init_args(controller)
    })
}

/// A collection installed with the arguments claimlink's
/// `build_origyn_nft_init_args` passes for everything that shapes the ICRC-3
/// log and the management calls: no `tx_window` (a zero window), no supply
/// cap, and every batch, memo and take limit left unset. The 100 transactions
/// per window are fixed by core_nft's `init` for every collection.
/// `test_mode` and the vetKD names stay as in the other setups; they do not
/// touch the log.
pub fn claimlink_init_args_test_setup() -> TestEnv {
    build(claimlink_init_args)
}

/// The claimlink-style collection above, installed as permanent.
pub fn permanent_test_setup() -> TestEnv {
    build(|controller| InitArgs {
        permanent: Some(true),
        ..claimlink_init_args(controller)
    })
}

/// [`default_test_setup`] on storage sub-canisters.
pub fn legacy_storage_test_setup() -> TestEnv {
    build(|controller| legacy(default_init_args(controller)))
}

/// [`legacy_storage_test_setup`] with the cycles its storage sub-canisters are
/// created and topped up with.
pub fn legacy_storage_test_setup_with_cycles(
    storage_cycles: Option<StorageCyclesConfig>,
) -> TestEnv {
    build(|controller| InitArgs {
        storage_cycles,
        ..legacy(default_init_args(controller))
    })
}

/// [`claimlink_init_args_test_setup`] on storage sub-canisters.
pub fn legacy_claimlink_test_setup() -> TestEnv {
    build(|controller| legacy(claimlink_init_args(controller)))
}

/// [`legacy_storage_test_setup`] installed from the live (pre-upgrade) wasm,
/// as a collection that exists today.
pub fn old_test_setup() -> TestEnv {
    let mut test_env = TestEnvBuilder::new();
    let init_args = legacy(default_init_args(test_env.controller));
    test_env.build_old(init_args)
}

fn build(init_args: impl FnOnce(Principal) -> InitArgs) -> TestEnv {
    let mut test_env = TestEnvBuilder::new();
    let init_args = init_args(test_env.controller);
    test_env.build(init_args)
}

fn legacy(init_args: InitArgs) -> InitArgs {
    InitArgs {
        built_in_storage: None,
        ..init_args
    }
}

fn controller_permissions(controller: Principal) -> PermissionManager {
    let mut user_permissions = HashMap::new();
    user_permissions.insert(
        controller,
        vec![
            Permission::Minting,
            Permission::ManageAuthorities,
            Permission::UpdateMetadata,
            Permission::UpdateCollectionMetadata,
            Permission::ReadUploads,
            Permission::UpdateUploads,
        ],
    );
    PermissionManager::new(user_permissions)
}

fn default_init_args(controller: Principal) -> InitArgs {
    InitArgs {
        test_mode: true,
        version: BuildVersion::min(),
        commit_hash: "commit_hash".to_string(),
        permissions: controller_permissions(controller),
        description: None,
        symbol: "MC".to_string(),
        name: "MyCollection".to_string(),
        logo: None,
        supply_cap: Some(Nat::from(10u64)),
        max_query_batch_size: None,
        max_update_batch_size: None,
        max_take_value: None,
        default_take_value: None,
        max_memo_size: None,
        atomic_batch_transfers: None,
        tx_window: None,
        permitted_drift: None,
        max_canister_storage_threshold: None,
        collection_metadata: HashMap::new(),
        approval_init: InitApprovalsArg {
            max_approvals_per_token_or_collection: Some(Nat::from(10u64)),
            max_revoke_approvals: Some(Nat::from(10u64)),
        },
        base_url: None,
        vetkd_key_name: "dfx_test_key".to_string(),
        vetkd_context: "vetkd_context".to_string(),
        storage_cycles: None,
        permanent: None,
        built_in_storage: Some(true),
    }
}

fn claimlink_init_args(controller: Principal) -> InitArgs {
    InitArgs {
        description: Some("Claimlink style collection".to_string()),
        symbol: "CL".to_string(),
        name: "ClaimlinkStyle".to_string(),
        supply_cap: None,
        approval_init: InitApprovalsArg {
            max_approvals_per_token_or_collection: Some(Nat::from(100u64)),
            max_revoke_approvals: Some(Nat::from(100u64)),
        },
        ..default_init_args(controller)
    }
}
