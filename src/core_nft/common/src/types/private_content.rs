use crate::AccessRights;
use crate::Sha256Hash;
use candid::Nat;
use candid::{CandidType, Principal};
use ic_cdk::management_canister::VetKDCurve;
use ic_cdk::management_canister::VetKDDeriveKeyArgs;
use ic_cdk::management_canister::VetKDKeyId;
use ic_cdk::management_canister::VetKDPublicKeyArgs;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const MAX_PRIVATE_CONTENT_SIZE: u64 = 100 * 1024 * 1024; // 100MB
pub const MAX_READERS_PER_ENTRY: usize = 100;
pub const CHUNK_SIZE: usize = 1024 * 1024; // 1MB

#[derive(Serialize, Deserialize, Clone)]
pub struct PrivateContentSystem {
    pub nft_private: HashMap<Nat, NftPrivateRecord>,
    pub temp_file_cache: HashMap<Sha256Hash, PrivateEntry>,
    pub config: PrivateContentConfig,
}

impl Default for PrivateContentSystem {
    fn default() -> Self {
        Self {
            nft_private: HashMap::new(),
            temp_file_cache: HashMap::new(),
            config: PrivateContentConfig::default(),
        }
    }
}

impl PrivateContentSystem {
    pub fn get_nft_private_entry(
        &self,
        token_id: Nat,
        entry_name: &str,
    ) -> Result<PrivateEntry, String> {
        self.nft_private
            .get(&token_id)
            .ok_or_else(|| format!("NFT {token_id} not found"))?
            .entries
            .get(entry_name)
            .cloned()
            .ok_or_else(|| format!("Private entry '{entry_name}' not found for NFT {token_id}"))
    }

    pub fn init_upload_validate(
        &self,
        hash: &Sha256Hash,
        encryption_mode: EncryptionMode,
        file_size: u64,
    ) -> Result<(), PrivateContentError> {
        if self.temp_file_cache.contains_key(hash) {
            return Err(PrivateContentError::AlreadyExists);
        }

        if file_size > MAX_PRIVATE_CONTENT_SIZE {
            return Err(PrivateContentError::ContentTooLarge);
        }

        match encryption_mode {
            EncryptionMode::AES256 => {
                if file_size % 16 != 0 {
                    return Err(PrivateContentError::StorageError(
                        "Encrypted content size must be divisible by 16 bytes (AES block size)"
                            .to_string(),
                    ));
                }
            }
        }

        Ok(())
    }

    pub fn init_upload_register(
        &mut self,
        hash: Sha256Hash,
        salt: Vec<u8>,
        owner_to_be: Principal,
        readers: HashMap<Principal, ReaderInfo>,
        storage_canister_id: Principal,
        storage_path: String,
        encryption_mode: EncryptionMode,
        plaintext_size: u64,
        expected_chunks: usize,
        file_size: u64,
        default_readers: &HashMap<Principal, ReaderInfo>,
    ) -> Result<(), PrivateContentError> {
        if self.temp_file_cache.contains_key(&hash) {
            return Err(PrivateContentError::AlreadyExists);
        }

        let canonical_identity =
            construct_canonical_identity(owner_to_be, &readers, default_readers);

        let entry = PrivateEntry {
            status: PrivateContentStatus::PendingUpload,
            readers,
            hash,
            salt,
            plaintext_size,
            file_size,
            encryption_mode,
            canonical_identity,
            previous_canonical_identity: None,
            storage_canister_id,
            storage_path,
            pending_upload: Some(PendingUpload {
                expected_chunks,
                received_chunks: HashMap::new(),
                chunk_size: CHUNK_SIZE,
                timestamp_ns: ic_cdk::api::time(),
            }),
            format_version: 1,
        };

        self.temp_file_cache.insert(hash, entry);
        Ok(())
    }

    pub fn upload_chunk_register(
        &mut self,
        plaintext_hash: &Sha256Hash,
        chunk_index: usize,
        data: Vec<u8>,
    ) -> Result<(), PrivateContentError> {
        let entry = self
            .temp_file_cache
            .get_mut(plaintext_hash)
            .ok_or(PrivateContentError::NotFound)?;

        if entry.status != PrivateContentStatus::PendingUpload {
            return Err(PrivateContentError::InvalidStateTransition);
        }

        let pending = entry
            .pending_upload
            .as_mut()
            .ok_or(PrivateContentError::InvalidStateTransition)?;

        if chunk_index >= pending.expected_chunks {
            return Err(PrivateContentError::InvalidChunk);
        }

        if data.len() > CHUNK_SIZE {
            return Err(PrivateContentError::ContentTooLarge);
        }

        pending.received_chunks.insert(chunk_index, data);

        Ok(())
    }

    pub fn finalize_upload_register(
        &mut self,
        hash: &Sha256Hash,
    ) -> Result<(), PrivateContentError> {
        let entry = self
            .temp_file_cache
            .get_mut(hash)
            .ok_or(PrivateContentError::NotFound)?;
        finish_pending(
            entry,
            PrivateContentStatus::PendingUpload,
            PrivateContentStatus::PendingMinting,
            true,
        )
    }

    /// [Self::finalize_upload_register] for an upload whose bytes the
    /// collection holds in its own stable memory. `received_chunks` only marks
    /// which chunks arrived, so the size was checked by the store instead.
    pub fn finalize_built_in_upload_register(
        &mut self,
        hash: &Sha256Hash,
    ) -> Result<(), PrivateContentError> {
        let entry = self
            .temp_file_cache
            .get_mut(hash)
            .ok_or(PrivateContentError::NotFound)?;
        finish_pending(
            entry,
            PrivateContentStatus::PendingUpload,
            PrivateContentStatus::PendingMinting,
            false,
        )
    }

    pub fn cancel_upload(&mut self, entry_hash: &Sha256Hash) -> Result<(), PrivateContentError> {
        self.temp_file_cache.remove(entry_hash);
        Ok(())
    }

    pub fn mint_private_content(
        &mut self,
        mut default_readers: HashMap<Principal, ReaderInfo>,
        entries_to_mint_hashs: HashMap<String, Sha256Hash>,
        token_id: Nat,
        owner: Principal,
    ) -> Result<(), PrivateContentError> {
        if self.nft_private.contains_key(&token_id) {
            return Err(PrivateContentError::AlreadyExists);
        }

        default_readers.remove(&owner);

        let mut private_record = NftPrivateRecord {
            default_readers,
            entries: HashMap::new(),
        };

        for (entry_name, entry_hash) in entries_to_mint_hashs {
            let mut entry = self
                .temp_file_cache
                .remove(&entry_hash)
                .ok_or(PrivateContentError::NotFound)?;
            if entry.status != PrivateContentStatus::PendingMinting
                && entry.status != PrivateContentStatus::Active
            {
                return Err(PrivateContentError::InvalidStateTransition);
            } else {
                entry.readers.remove(&owner);
                entry.status = PrivateContentStatus::Active;
                private_record.entries.insert(entry_name, entry);
            }
        }

        self.nft_private.insert(token_id, private_record);
        Ok(())
    }

    pub fn append_private_content(
        &mut self,
        mut default_readers: HashMap<Principal, ReaderInfo>,
        entries_to_append_hashs: HashMap<String, Sha256Hash>,
        token_id: Nat,
        owner: Principal,
    ) -> Result<(), PrivateContentError> {
        default_readers.remove(&owner);

        let record = self
            .nft_private
            .entry(token_id.clone())
            .or_insert_with(|| NftPrivateRecord {
                default_readers: default_readers.clone(),
                entries: HashMap::new(),
            });

        for (k, v) in default_readers {
            record.default_readers.insert(k, v);
        }

        for (entry_name, entry_hash) in entries_to_append_hashs {
            if record.entries.contains_key(&entry_name) {
                return Err(PrivateContentError::AlreadyExists);
            }
            let mut entry = self
                .temp_file_cache
                .remove(&entry_hash)
                .ok_or(PrivateContentError::NotFound)?;
            if entry.status != PrivateContentStatus::PendingMinting
                && entry.status != PrivateContentStatus::Active
            {
                return Err(PrivateContentError::InvalidStateTransition);
            } else {
                entry.readers.remove(&owner);
                entry.status = PrivateContentStatus::Active;
                record.entries.insert(entry_name, entry);
            }
        }

        Ok(())
    }

    pub fn set_readers(
        &mut self,
        token_id: Nat,
        entry_name: &str,
        nft_owner: Principal,
        readers: HashMap<Principal, ReaderInfo>,
    ) -> Result<(), String> {
        let record = self
            .nft_private
            .get_mut(&token_id)
            .ok_or("No private NFT data was found")?;

        let entry = record
            .entries
            .get_mut(entry_name)
            .ok_or("No private entry was found for given NFT")?;

        entry.set_readers(nft_owner, readers, &record.default_readers)?;

        Ok(())
    }

    pub fn reencryption_validate(
        &self,
        token_id: &Nat,
        entry_name: &str,
        plaintext_hash: &Sha256Hash,
        plaintext_size: u64,
        file_size: u64,
        storage_canister_id: Principal,
        storage_path: String,
    ) -> Result<(), PrivateContentError> {
        let record = self
            .nft_private
            .get(token_id)
            .ok_or(PrivateContentError::NotFound)?;

        let entry = record
            .entries
            .get(entry_name)
            .ok_or(PrivateContentError::NotFound)?;

        if entry.status != PrivateContentStatus::PendingReencryption {
            return Err(PrivateContentError::InvalidStateTransition);
        }

        if entry.storage_path != storage_path {
            return Err(PrivateContentError::StorageError(
                "Storage paht should be the same for file reupload".to_string(),
            ));
        }

        if entry.hash != *plaintext_hash {
            return Err(PrivateContentError::StorageError(
                "Plaintext hash mismatch".to_string(),
            ));
        }

        if entry.plaintext_size != plaintext_size {
            return Err(PrivateContentError::StorageError(
                "Plaintext size mismatch".to_string(),
            ));
        }

        if entry.file_size != file_size {
            return Err(PrivateContentError::StorageError(
                "File size mismatch".to_string(),
            ));
        }

        Ok(())
    }

    pub fn init_reencryption_store(
        &mut self,
        token_id: &Nat,
        entry_name: &str,
        expected_chunks: usize,
        storage_canister_id: Principal,
        storage_path: String,
        // encryption_mode: EncryptionMode, // NOTE: cannot be changed for now, since this affects the file size. If the filesize is smaller than the initially uploaded ciphertext- then it should be acceptible
    ) -> Result<(), PrivateContentError> {
        let record = self
            .nft_private
            .get_mut(token_id)
            .ok_or(PrivateContentError::NotFound)?;

        let entry = record
            .entries
            .get_mut(entry_name)
            .ok_or(PrivateContentError::NotFound)?;

        entry.storage_canister_id = storage_canister_id;
        entry.storage_path = storage_path;
        entry.pending_upload = Some(PendingUpload {
            expected_chunks,
            received_chunks: HashMap::new(),
            chunk_size: CHUNK_SIZE,
            timestamp_ns: ic_cdk::api::time(),
        });
        // entry.encryption_mode = encryption_mode;

        Ok(())
    }

    pub fn reupload_chunk_register(
        &mut self,
        token_id: &Nat,
        entry_name: &str,
        chunk_index: usize,
        data: Vec<u8>,
    ) -> Result<(), PrivateContentError> {
        let record = self
            .nft_private
            .get_mut(token_id)
            .ok_or(PrivateContentError::NotFound)?;
        let entry = record
            .entries
            .get_mut(entry_name)
            .ok_or(PrivateContentError::NotFound)?;

        if entry.status != PrivateContentStatus::PendingReencryption {
            return Err(PrivateContentError::InvalidStateTransition);
        }

        let pending = entry
            .pending_upload
            .as_mut()
            .ok_or(PrivateContentError::InvalidStateTransition)?;

        if chunk_index >= pending.expected_chunks {
            return Err(PrivateContentError::InvalidChunk);
        }

        if data.len() > CHUNK_SIZE {
            return Err(PrivateContentError::ContentTooLarge);
        }

        pending.received_chunks.insert(chunk_index, data);

        Ok(())
    }

    pub fn finalize_reupload_register(
        &mut self,
        token_id: &Nat,
        entry_name: &str,
    ) -> Result<(), PrivateContentError> {
        let entry = self.nft_entry_mut(token_id, entry_name)?;
        finish_pending(
            entry,
            PrivateContentStatus::PendingReencryption,
            PrivateContentStatus::Active,
            true,
        )
    }

    /// [Self::finalize_reupload_register] for a reupload whose bytes the
    /// collection holds in its own stable memory.
    pub fn finalize_built_in_reupload_register(
        &mut self,
        token_id: &Nat,
        entry_name: &str,
    ) -> Result<(), PrivateContentError> {
        let entry = self.nft_entry_mut(token_id, entry_name)?;
        finish_pending(
            entry,
            PrivateContentStatus::PendingReencryption,
            PrivateContentStatus::Active,
            false,
        )
    }

    fn nft_entry_mut(
        &mut self,
        token_id: &Nat,
        entry_name: &str,
    ) -> Result<&mut PrivateEntry, PrivateContentError> {
        self.nft_private
            .get_mut(token_id)
            .ok_or(PrivateContentError::NotFound)?
            .entries
            .get_mut(entry_name)
            .ok_or(PrivateContentError::NotFound)
    }
}

/// Closes the pending upload of `entry`, which must be in `from`, and moves it
/// to `to`. `sum_bytes` checks the received chunk bytes add up to the file
/// size; uploads whose bytes are held elsewhere have that checked there.
fn finish_pending(
    entry: &mut PrivateEntry,
    from: PrivateContentStatus,
    to: PrivateContentStatus,
    sum_bytes: bool,
) -> Result<(), PrivateContentError> {
    if entry.status != from {
        return Err(PrivateContentError::InvalidStateTransition);
    }

    let pending = entry
        .pending_upload
        .as_ref()
        .ok_or(PrivateContentError::InvalidStateTransition)?;

    if pending.received_chunks.len() != pending.expected_chunks {
        return Err(PrivateContentError::InvalidChunk);
    }

    if sum_bytes {
        let actual_size: u64 = pending
            .received_chunks
            .values()
            .map(|c| c.len() as u64)
            .sum();

        if actual_size != entry.file_size {
            return Err(PrivateContentError::ContentTooLarge);
        }
    }

    entry.status = to;
    entry.pending_upload = None;

    Ok(())
}

#[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
pub struct NftPrivateRecord {
    pub default_readers: HashMap<Principal, ReaderInfo>,
    pub entries: HashMap<String, PrivateEntry>,
}

impl NftPrivateRecord {
    pub fn new() -> Self {
        Self {
            default_readers: HashMap::new(),
            entries: HashMap::new(),
        }
    }
}

#[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
pub struct PrivateEntry {
    pub status: PrivateContentStatus,
    pub readers: HashMap<Principal, ReaderInfo>,
    pub hash: Sha256Hash,
    pub salt: Vec<u8>,
    pub plaintext_size: u64,
    pub file_size: u64,
    pub encryption_mode: EncryptionMode,
    pub canonical_identity: Vec<u8>,
    pub previous_canonical_identity: Option<Vec<u8>>,
    pub storage_canister_id: Principal,
    pub storage_path: String,
    #[serde(default)]
    pub pending_upload: Option<PendingUpload>,
    pub format_version: u8,
}

impl PrivateEntry {
    pub fn set_readers(
        &mut self,
        nft_owner: Principal,
        readers: HashMap<Principal, ReaderInfo>,
        default_readers: &HashMap<Principal, ReaderInfo>,
    ) -> Result<(), String> {
        let new_readers: HashMap<_, _> = readers
            .clone()
            .into_iter()
            .filter(|(principal, _)| *principal != nft_owner)
            .collect();

        if new_readers.len() > MAX_READERS_PER_ENTRY {
            return Err(format!(
                "Maximum number of readers exceeded: {}",
                MAX_READERS_PER_ENTRY
            ));
        }

        let new_identity = construct_canonical_identity(nft_owner, &readers, default_readers);

        if self.readers != new_readers || self.canonical_identity != new_identity {
            if self.status != PrivateContentStatus::PendingReencryption {
                self.previous_canonical_identity = Some(self.canonical_identity.clone());
            }

            self.readers = new_readers;
            self.canonical_identity = new_identity;

            if self.status != PrivateContentStatus::PendingUpload {
                self.status = PrivateContentStatus::PendingReencryption;
            }
        }

        Ok(())
    }
}

#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReaderInfo {
    pub rights: AccessRights,
    pub alias: Option<String>,
}

#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum PrivateContentStatus {
    PendingUpload,
    PendingMinting,
    Active,
    PendingReencryption,
}

#[derive(CandidType, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct PendingUpload {
    pub expected_chunks: usize,
    pub received_chunks: HashMap<usize, Vec<u8>>,
    pub chunk_size: usize,
    pub timestamp_ns: u64,
}

#[derive(CandidType, Serialize, Deserialize, Copy, Clone, Debug, PartialEq)]
pub enum EncryptionMode {
    AES256,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PrivateContentConfig {
    pub vetkd_key_name: String,
    pub vetkd_context: String,
}

impl Default for PrivateContentConfig {
    fn default() -> Self {
        Self {
            vetkd_key_name: "dfx_test_key".to_string(),
            vetkd_context: "vetkd_context".to_string(),
        }
    }
}

impl PrivateContentConfig {
    fn vetkd_key_id(&self) -> VetKDKeyId {
        VetKDKeyId {
            curve: VetKDCurve::Bls12_381_G2,
            name: self.vetkd_key_name.clone(),
        }
    }

    pub async fn derive_public_key(&self) -> Result<Vec<u8>, String> {
        let request = VetKDPublicKeyArgs {
            canister_id: None,
            context: self.vetkd_context.clone().into(),
            key_id: self.vetkd_key_id(),
        };

        let reply = ic_cdk::management_canister::vetkd_public_key(&request)
            .await
            .map_err(|e| format!("failed to derive public key: {:?}", e))?;

        Ok(reply.public_key)
    }

    pub async fn derive_vetkey(
        &self,
        input: Vec<u8>,
        transport_public_key: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        let request = VetKDDeriveKeyArgs {
            input,
            context: self.vetkd_context.clone().into(),
            transport_public_key,
            key_id: self.vetkd_key_id(),
        };

        let reply = ic_cdk::management_canister::vetkd_derive_key(&request)
            .await
            .map_err(|e| format!("failed to derive vetkey: {:?}", e))?;

        Ok(reply.encrypted_key)
    }
}

#[derive(CandidType, Serialize, Deserialize, Clone, Debug)]
pub enum PrivateContentError {
    AlreadyExists,
    InvalidStateTransition,
    NotEnabled,
    NotFound,
    Unauthorized,
    InvalidStatus,
    TooManyReaders,
    ContentTooLarge,
    InvalidChunk,
    StorageError(String),
    VetkdNotConfigured,
    VetkdError(String),
}

pub fn construct_canonical_identity(
    owner: Principal,
    readers: &HashMap<Principal, ReaderInfo>,
    default_readers: &HashMap<Principal, ReaderInfo>,
) -> Vec<u8> {
    let resolved_readers = resolve_readers(readers, default_readers);

    let mut principals: Vec<Principal> = resolved_readers.keys().cloned().collect();
    if !principals.contains(&owner) {
        principals.push(owner);
    }
    principals.sort();

    let joined = principals
        .iter()
        .map(|p| p.to_text())
        .collect::<Vec<_>>()
        .join(",");
    joined.into_bytes()
}

pub fn resolve_readers(
    entry_readers: &HashMap<Principal, ReaderInfo>,
    default_readers: &HashMap<Principal, ReaderInfo>,
) -> HashMap<Principal, ReaderInfo> {
    let mut readers = default_readers.clone();
    readers.extend(entry_readers.clone()); // entry_readers has priority and overwrites all the readers accesses
    readers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending_entry(status: PrivateContentStatus, expected_chunks: usize) -> PrivateEntry {
        PrivateEntry {
            status,
            readers: HashMap::new(),
            hash: [7u8; 32],
            salt: vec![],
            plaintext_size: 32,
            file_size: 32,
            encryption_mode: EncryptionMode::AES256,
            canonical_identity: vec![],
            previous_canonical_identity: None,
            storage_canister_id: Principal::anonymous(),
            storage_path: "p/secret".to_string(),
            pending_upload: Some(PendingUpload {
                expected_chunks,
                received_chunks: HashMap::new(),
                chunk_size: CHUNK_SIZE,
                timestamp_ns: 0,
            }),
            format_version: 1,
        }
    }

    fn system_with(entry: PrivateEntry) -> PrivateContentSystem {
        let mut system = PrivateContentSystem::default();
        system.temp_file_cache.insert(entry.hash, entry);
        system
    }

    #[test]
    fn built_in_finalize_counts_chunk_markers_without_bytes() {
        let hash = [7u8; 32];
        let mut system = system_with(pending_entry(PrivateContentStatus::PendingUpload, 2));
        // Built-in uploads record that a chunk arrived, not its bytes.
        system.upload_chunk_register(&hash, 0, vec![]).unwrap();
        assert!(matches!(
            system.finalize_built_in_upload_register(&hash),
            Err(PrivateContentError::InvalidChunk)
        ));
        system.upload_chunk_register(&hash, 1, vec![]).unwrap();

        // The byte-summing finalize would refuse empty markers.
        assert!(matches!(
            system.clone().finalize_upload_register(&hash),
            Err(PrivateContentError::ContentTooLarge)
        ));
        system.finalize_built_in_upload_register(&hash).unwrap();

        let entry = &system.temp_file_cache[&hash];
        assert_eq!(entry.status, PrivateContentStatus::PendingMinting);
        assert!(entry.pending_upload.is_none());
    }

    #[test]
    fn built_in_reupload_finalize_returns_the_entry_to_active() {
        let mut system = PrivateContentSystem::default();
        let token_id = Nat::from(3u64);
        let mut record = NftPrivateRecord::new();
        record.entries.insert(
            "doc".to_string(),
            pending_entry(PrivateContentStatus::PendingReencryption, 1),
        );
        system.nft_private.insert(token_id.clone(), record);

        system
            .reupload_chunk_register(&token_id, "doc", 0, vec![])
            .unwrap();
        system
            .finalize_built_in_reupload_register(&token_id, "doc")
            .unwrap();

        let entry = system.get_nft_private_entry(token_id.clone(), "doc").unwrap();
        assert_eq!(entry.status, PrivateContentStatus::Active);
        assert!(entry.pending_upload.is_none());
        assert!(matches!(
            system.finalize_built_in_reupload_register(&token_id, "doc"),
            Err(PrivateContentError::InvalidStateTransition)
        ));
    }
}
