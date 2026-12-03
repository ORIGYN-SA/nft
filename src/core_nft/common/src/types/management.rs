use crate::types::permissions::Permission;
use crate::types::value_custom::CustomValue;

use crate::EntryName;
use crate::FilePath;
use bity_ic_storage_canister_api::types::storage::UploadState;
use candid::{CandidType, Nat, Principal};
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc1::account::Account;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub mod mint {
    use super::*;
    use crate::ReaderInfo;
    use crate::Sha256Hash;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct MintRequest {
        pub token_owner: Account,
        pub memo: Option<serde_bytes::ByteBuf>,
        pub metadata: Vec<(String, ICRC3Value)>,
        pub private_content: Option<NftPrivateRecordMint>,
        pub public_content: Option<NftPublicRecordMint>,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
    pub struct NftPrivateRecordMint {
        pub default_readers: HashMap<Principal, ReaderInfo>,
        pub entries: HashMap<EntryName, Sha256Hash>,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
    pub struct NftPublicRecordMint {
        pub entries: HashMap<EntryName, FilePath>,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub mint_requests: Vec<MintRequest>,
    }
    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum MintError {
        ConcurrentManagementCall,
        ExceedMaxAllowedSupplyCap,
        TokenAlreadyExists,
        InvalidMemo,
        StorageCanisterError(String),
    }
    pub type Response = Result<Nat, MintError>;
}

pub mod append_file {
    use super::*;
    use crate::ReaderInfo;
    use crate::Sha256Hash;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct AppendFileRequest {
        pub token_id: Nat,
        pub public_content: Option<NftPublicRecordAppend>,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
    pub struct NftPrivateRecordAppend {
        pub default_readers: HashMap<Principal, ReaderInfo>,
        pub entries: HashMap<EntryName, Sha256Hash>,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
    pub struct NftPublicRecordAppend {
        pub entries: HashMap<EntryName, FilePath>,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub append_file_requests: Vec<AppendFileRequest>,
    }

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum AppendFileError {
        ConcurrentManagementCall,
        FileAlreadyExists,
        TokenDoesNotExists,
        InvalidStateTransition,
        InvalidMemo,
        NotFound,
        StorageCanisterError(String),
    }
    pub type Response = Result<(), AppendFileError>;
}

pub mod burn_nft {
    use super::*;

    pub type Args = Nat;
    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum BurnNftError {
        NotTokenOwner,
        ConcurrentManagementCall,
        TokenDoesNotExist,
        StorageCanisterError(String),
        /// The collection was installed as permanent: its tokens can't be burned.
        CollectionIsPermanent,
    }
    pub type Response = Result<(), BurnNftError>;
}

pub mod update_nft_metadata {
    use super::*;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub token_id: Nat,
        pub metadata: Vec<(String, ICRC3Value)>,
        pub memo: Option<serde_bytes::ByteBuf>,
    }
    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum UpdateNftMetadataError {
        ConcurrentManagementCall,
        TokenDoesNotExist,
        StorageCanisterError(String),
        InvalidMemo(String),
        /// The collection was installed as permanent, so every edit must log
        /// the full previous and new metadata: `HashOnly` is refused.
        FullLogRequired,
    }
    /// `Ok` is the index of the `7update_token` block the call wrote.
    pub type Response = Result<Nat, UpdateNftMetadataError>;
}

pub mod update_nft_metadata_batch {
    use super::*;

    /// Most items one call takes. Every collection's ICRC-3 log takes at most
    /// 50 blocks in one message (half its fixed 100 transactions per window),
    /// so a larger batch could only trap after writing. 50 is an upper bound,
    /// not a promise: blocks still in the log's window from earlier messages
    /// lower what one message can add.
    pub const MAX_METADATA_BATCH_ITEMS: usize = 50;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Item {
        pub token_id: Nat,
        pub metadata: Vec<(String, ICRC3Value)>,
    }

    /// How each `7update_token` block records its change. `Full` logs the
    /// previous and the new metadata maps. `HashOnly` logs only their ICRC-3
    /// representation-independent hashes, so the previous values never enter
    /// the permanent log.
    #[derive(CandidType, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LogMode {
        Full,
        HashOnly,
    }

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub items: Vec<Item>,
        pub memo: Option<serde_bytes::ByteBuf>,
        pub log: LogMode,
    }

    /// `Ok` is the index of each item's `7update_token` block, in item order.
    pub type Response = Result<Vec<Nat>, super::update_nft_metadata::UpdateNftMetadataError>;
}
pub mod get_collection_settings {
    use super::*;

    pub type Args = ();
    /// Settings fixed when the collection was installed.
    #[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
    pub struct CollectionSettings {
        /// Tokens can't be burned, and every edit logs the full previous and
        /// new metadata.
        pub permanent: bool,
        /// Uploaded files live in the collection's own stable memory, not in
        /// storage sub-canisters.
        pub built_in_storage: bool,
    }
    pub type Response = CollectionSettings;
}

pub mod get_upload_status {
    use super::*;

    pub type Args = String;
    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum GetUploadStatusError {
        UploadNotFound,
        StorageCanisterError(String),
    }
    pub type Response = Result<UploadState, GetUploadStatusError>;
}

pub mod get_all_uploads {
    use super::*;

    pub type Args0 = Option<Nat>;
    pub type Args1 = Option<Nat>;
    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum GetAllUploadsError {
        StorageCanisterError(String),
    }
    pub type Response = Result<HashMap<String, UploadState>, GetAllUploadsError>;
}

pub mod update_collection_metadata {
    use super::*;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub description: Option<String>,
        pub symbol: Option<String>,
        pub name: Option<String>,
        pub logo: Option<String>,
        pub supply_cap: Option<Nat>,
        pub max_query_batch_size: Option<Nat>,
        pub max_update_batch_size: Option<Nat>,
        pub max_take_value: Option<Nat>,
        pub default_take_value: Option<Nat>,
        pub max_memo_size: Option<Nat>,
        pub atomic_batch_transfers: Option<bool>,
        pub tx_window: Option<Nat>,
        pub permitted_drift: Option<Nat>,
        pub max_canister_storage_threshold: Option<Nat>,
        pub collection_metadata: Option<HashMap<String, CustomValue>>,
    }
    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum UpdateCollectionMetadataError {
        ConcurrentManagementCall,
        StorageCanisterError(String),
        InvalidMetadataKey(String),
    }
    pub type Response = Result<(), UpdateCollectionMetadataError>;
}

pub mod init_upload {
    use bity_ic_storage_canister_api::updates::init_upload;
    pub use bity_ic_storage_canister_api::updates::init_upload::InitUploadResp;
    use candid::CandidType;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum InitUploadError {
        ContentTooLarge,
        ConcurrentManagementCall,
        FileAlreadyExists,
        StorageCanisterError(String),
    }

    pub type Args = init_upload::Args;
    pub type Response = Result<init_upload::InitUploadResp, InitUploadError>;

    pub fn from_storage_response(resp: init_upload::Response) -> Response {
        match resp {
            Ok(data) => Ok(data),
            Err(e) => match e {
                init_upload::InitUploadError::FileAlreadyExists => {
                    Err(InitUploadError::FileAlreadyExists)
                }
                _ => Err(InitUploadError::StorageCanisterError(format!("{:?}", e))),
            },
        }
    }
}

pub mod init_reupload {
    use bity_ic_storage_canister_api::updates::init_reupload;
    pub use bity_ic_storage_canister_api::updates::init_reupload::InitReuploadResp;
    use candid::CandidType;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum InitReuploadError {
        FileNotFound,
        FileSizeMismatch,
        ConcurrentManagementCall,
        InvalidStateTransition,
        StorageCanisterError(String),
    }

    pub type Args = init_reupload::Args;
    pub type Response = Result<InitReuploadResp, InitReuploadError>;

    pub fn from_storage_response(resp: init_reupload::Response) -> Response {
        match resp {
            Ok(data) => Ok(data),
            Err(e) => match e {
                init_reupload::InitReuploadError::FileNotFound => {
                    Err(InitReuploadError::FileNotFound)
                }
                init_reupload::InitReuploadError::FileSizeMismatch => {
                    Err(InitReuploadError::FileSizeMismatch)
                }
                _ => Err(InitReuploadError::StorageCanisterError(format!("{:?}", e))),
            },
        }
    }
}

pub mod store_chunk {
    use bity_ic_storage_canister_api::updates::store_chunk;
    pub use bity_ic_storage_canister_api::updates::store_chunk::StoreChunkResp;
    use candid::CandidType;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum StoreChunkError {
        InvalidFilePath,
        InvalidStateTransition,
        InvalidChunkId,
        InvalidChunkData,
        ConcurrentManagementCall,
        UploadNotInitialized,
        UploadAlreadyFinalized,
        StorageCanisterError(String),
    }

    pub type Args = store_chunk::Args;
    pub type Response = Result<store_chunk::StoreChunkResp, StoreChunkError>;

    pub fn from_storage_response(resp: store_chunk::Response) -> Response {
        match resp {
            Ok(data) => Ok(data),
            Err(e) => match e {
                store_chunk::StoreChunkError::UploadNotInitialized => {
                    Err(StoreChunkError::UploadNotInitialized)
                }
                store_chunk::StoreChunkError::UploadAlreadyFinalized => {
                    Err(StoreChunkError::UploadAlreadyFinalized)
                }
                _ => Err(StoreChunkError::StorageCanisterError(format!("{:?}", e))),
            },
        }
    }
}

pub mod finalize_upload {
    use bity_ic_storage_canister_api::updates::finalize_upload;
    pub use bity_ic_storage_canister_api::updates::finalize_upload::FinalizeUploadResp;
    use candid::CandidType;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum FinalizeUploadError {
        ConcurrentManagementCall,
        UploadNotStarted,
        UploadAlreadyFinalized,
        IncompleteUpload,
        StorageCanisterError(String),
    }

    pub type Args = finalize_upload::Args;
    pub type Response = Result<finalize_upload::FinalizeUploadResp, FinalizeUploadError>;

    pub fn from_storage_response(resp: finalize_upload::Response) -> Response {
        match resp {
            Ok(data) => Ok(data),
            Err(e) => match e {
                finalize_upload::FinalizeUploadError::UploadNotStarted => {
                    Err(FinalizeUploadError::UploadNotStarted)
                }
                finalize_upload::FinalizeUploadError::UploadAlreadyFinalized => {
                    Err(FinalizeUploadError::UploadAlreadyFinalized)
                }
                finalize_upload::FinalizeUploadError::IncompleteUpload => {
                    Err(FinalizeUploadError::IncompleteUpload)
                }
                _ => Err(FinalizeUploadError::StorageCanisterError(format!(
                    "{:?}",
                    e
                ))),
            },
        }
    }
}

pub mod cancel_upload {
    use bity_ic_storage_canister_api::updates::cancel_upload;
    pub use bity_ic_storage_canister_api::updates::cancel_upload::CancelUploadResp;
    use candid::CandidType;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum CancelUploadError {
        InvalidFilePath,
        ConcurrentManagementCall,
        UploadNotInitialized,
        UploadAlreadyFinalized,
        StorageCanisterError(String),
    }

    pub type Args = cancel_upload::Args;
    pub type Response = Result<cancel_upload::CancelUploadResp, CancelUploadError>;

    pub fn from_storage_response(resp: cancel_upload::Response) -> Response {
        match resp {
            Ok(data) => Ok(data),
            Err(e) => match e {
                cancel_upload::CancelUploadError::UploadNotInitialized => {
                    Err(CancelUploadError::UploadNotInitialized)
                }
                cancel_upload::CancelUploadError::UploadAlreadyFinalized => {
                    Err(CancelUploadError::UploadAlreadyFinalized)
                }
                cancel_upload::CancelUploadError::InvalidFilePath => {
                    Err(CancelUploadError::InvalidFilePath)
                }
            },
        }
    }
}

pub mod grant_permission {
    use super::*;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub principal: Principal,
        pub permission: Permission,
    }
    pub type Response = Result<(), GrantPermissionError>;

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum GrantPermissionError {
        ConcurrentManagementCall,
        DefaultError(String),
    }
}

pub mod revoke_permission {
    use super::*;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub principal: Principal,
        pub permission: Permission,
    }
    pub type Response = Result<(), RevokePermissionError>;

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum RevokePermissionError {
        ConcurrentManagementCall,
        DefaultError(String),
    }
}

pub mod get_user_permissions {
    use super::*;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub principal: Principal,
    }
    pub type Response = Result<Vec<Permission>, GetUserPermissionsError>;

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum GetUserPermissionsError {
        UserNotFound,
        DefaultError(String),
    }
}

pub mod has_permission {
    use super::*;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub struct Args {
        pub principal: Principal,
        pub permission: Permission,
    }
    pub type Response = Result<bool, HasPermissionError>;

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum HasPermissionError {
        DefaultError(String),
    }
}

pub mod migration_icrc3_add_transaction {
    use super::*;
    use bity_ic_icrc3::transaction::ICRC37TransactionData;
    use bity_ic_icrc3::transaction::ICRC7TransactionData;

    #[derive(CandidType, Serialize, Deserialize, Clone)]
    pub enum TransactionType {
        ICRC7(ICRC7TransactionData),
        ICRC37(ICRC37TransactionData),
    }

    pub type Args = (u64, String, TransactionType);
    pub type Response = Result<(), MigrationIcrc3AddTransactionError>;

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum MigrationIcrc3AddTransactionError {
        DefaultError(String),
    }
}
pub mod remove_file {
    use bity_ic_storage_canister_api::updates::remove_file;
    pub use bity_ic_storage_canister_api::updates::remove_file::RemoveFileResp;
    use candid::CandidType;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, CandidType, Debug)]
    pub enum RemoveFileError {
        InvalidFilePath,
        UploadNotInitialized,
        StorageCanisterError(String),
    }

    pub type Args = remove_file::Args;
    pub type Response = Result<RemoveFileResp, RemoveFileError>;

    pub fn from_storage_response(resp: remove_file::Response) -> Response {
        match resp {
            Ok(data) => Ok(data),
            Err(e) => match e {
                remove_file::RemoveFileError::InvalidFilePath => {
                    Err(RemoveFileError::InvalidFilePath)
                }
                remove_file::RemoveFileError::UploadNotInitialized => {
                    Err(RemoveFileError::UploadNotInitialized)
                }
            },
        }
    }
}
