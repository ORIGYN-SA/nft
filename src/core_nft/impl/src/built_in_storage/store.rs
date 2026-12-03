//! Files a collection with built-in storage keeps in its own stable memory.
//!
//! The bytes live in a stable map keyed by (blob, chunk index) and are written
//! there the moment a chunk arrives. Everything else, which files exist, how
//! their chunks are laid out and which uploads are in flight, is heap
//! bookkeeping in [BuiltInStore]. That bookkeeping is serialized with the rest
//! of the canister state at every upgrade, so it must never hold file bytes.
//!
//! Every upload, a reupload included, writes to a fresh blob, so staged chunks
//! never overwrite a finalized file: the old bytes keep serving until finalize
//! swaps the blob in. Freed blobs go to a queue that is drained under an
//! instruction budget, because freeing a large file costs more than one
//! message may spend.

use ic_stable_structures::storable::Bound;
use ic_stable_structures::{Memory, StableBTreeMap, Storable};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Most bytes one chunk may carry, the same limit uploads to a storage
/// canister have.
pub const MAX_CHUNK_BYTES: u64 = 1024 * 1024;

/// Most chunks one file may be split into. It bounds the heap bookkeeping of
/// an upload whatever chunk size the uploader picks.
pub const MAX_CHUNKS_PER_FILE: u64 = 10_000;

/// Most bytes one built-in file may hold.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// Most bytes a collection may hold in built-in files: finalized files, the
/// declared size of every upload in flight, and freed files whose chunks are
/// not deleted yet.
pub const MAX_COLLECTION_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// Longest path a built-in file may have.
pub const MAX_PATH_LEN: usize = 512;

/// Paths `http_request` answers itself. A file stored under one of them could
/// never be served.
const RESERVED_PATHS: [&str; 3] = ["logs", "traces", "metrics"];

/// Where one chunk of one blob is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChunkKey {
    pub blob: u64,
    pub index: u32,
}

impl ChunkKey {
    const SIZE: usize = 12;

    /// Big-endian, so the byte order of two keys is their (blob, index) order.
    fn encode(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        bytes[..8].copy_from_slice(&self.blob.to_be_bytes());
        bytes[8..].copy_from_slice(&self.index.to_be_bytes());
        bytes
    }
}

impl Storable for ChunkKey {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.encode().to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.encode().to_vec()
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        let mut blob = [0u8; 8];
        let mut index = [0u8; 4];
        blob.copy_from_slice(&bytes[..8]);
        index.copy_from_slice(&bytes[8..Self::SIZE]);
        Self {
            blob: u64::from_be_bytes(blob),
            index: u32::from_be_bytes(index),
        }
    }

    const BOUND: Bound = Bound::Bounded {
        max_size: Self::SIZE as u32,
        is_fixed_size: true,
    };
}

/// The chunk bytes of every blob, in stable memory.
pub struct Chunks<M: Memory> {
    map: StableBTreeMap<ChunkKey, Vec<u8>, M>,
}

impl<M: Memory> Chunks<M> {
    pub fn init(memory: M) -> Self {
        Self {
            map: StableBTreeMap::init(memory),
        }
    }

    fn put(&mut self, key: ChunkKey, bytes: Vec<u8>) {
        self.map.insert(key, bytes);
    }

    fn get(&self, key: ChunkKey) -> Option<Vec<u8>> {
        self.map.get(&key)
    }

    fn remove(&mut self, key: ChunkKey) {
        self.map.remove(&key);
    }

    /// Chunks currently stored, across every blob.
    pub fn len(&self) -> u64 {
        self.map.len()
    }
}

/// Whether a file came through the public or the private upload calls. A
/// public file is written once; a private one may be re-encrypted in place.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Public,
    Private,
}

/// How a finalized file's bytes are split over its chunks.
///
/// Uploaders are free to send chunks of uneven length as long as they add up
/// to the declared size, so the lengths are kept. The common case, every chunk
/// full but the last, is stored without a per-chunk list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ChunkLayout {
    /// Every chunk holds `chunk_len` bytes except the last, which holds the
    /// rest of the file.
    Uniform { chunk_len: u32, count: u32 },
    /// The length of every chunk, in order.
    Uneven { lens: Vec<u32> },
}

/// The part of one chunk a read needs: bytes `start..end` of chunk `index`.
#[derive(Debug, PartialEq, Eq)]
pub struct Piece {
    pub index: u32,
    pub start: usize,
    pub end: usize,
}

impl ChunkLayout {
    pub fn from_lens(lens: &[u32]) -> Self {
        match lens.split_last() {
            None => ChunkLayout::Uniform {
                chunk_len: 0,
                count: 0,
            },
            Some((last, rest)) => {
                let chunk_len = lens[0];
                let uniform = chunk_len > 0
                    && rest.iter().all(|len| *len == chunk_len)
                    && *last > 0
                    && *last <= chunk_len;
                if uniform {
                    ChunkLayout::Uniform {
                        chunk_len,
                        count: lens.len() as u32,
                    }
                } else {
                    ChunkLayout::Uneven {
                        lens: lens.to_vec(),
                    }
                }
            }
        }
    }

    pub fn count(&self) -> u32 {
        match self {
            ChunkLayout::Uniform { count, .. } => *count,
            ChunkLayout::Uneven { lens } => lens.len() as u32,
        }
    }

    fn len_of(&self, index: u32, size: u64) -> u64 {
        match self {
            ChunkLayout::Uniform { chunk_len, count } => {
                if index + 1 == *count {
                    size - (*count as u64 - 1) * *chunk_len as u64
                } else {
                    *chunk_len as u64
                }
            }
            ChunkLayout::Uneven { lens } => lens[index as usize] as u64,
        }
    }

    /// The chunk holding byte `offset`, and where that chunk starts.
    fn locate(&self, size: u64, offset: u64) -> Option<(u32, u64)> {
        match self {
            ChunkLayout::Uniform { chunk_len, count } => {
                if *chunk_len == 0 || offset >= size {
                    return None;
                }
                let index = (offset / *chunk_len as u64) as u32;
                (index < *count).then(|| (index, index as u64 * *chunk_len as u64))
            }
            ChunkLayout::Uneven { lens } => {
                let mut start = 0u64;
                for (index, len) in lens.iter().enumerate() {
                    let end = start + *len as u64;
                    if offset < end {
                        return Some((index as u32, start));
                    }
                    start = end;
                }
                None
            }
        }
    }

    /// The chunk parts that make up bytes `offset..offset + len` of a file of
    /// `size` bytes, clamped to the end of the file.
    pub fn pieces(&self, size: u64, offset: u64, len: u64) -> Vec<Piece> {
        let end = offset.saturating_add(len).min(size);
        let mut pieces = vec![];
        if offset >= end {
            return pieces;
        }
        let Some((mut index, mut chunk_start)) = self.locate(size, offset) else {
            return pieces;
        };
        let mut position = offset;
        while position < end && index < self.count() {
            let chunk_end = chunk_start + self.len_of(index, size);
            let piece_end = end.min(chunk_end);
            if piece_end > position {
                pieces.push(Piece {
                    index,
                    start: (position - chunk_start) as usize,
                    end: (piece_end - chunk_start) as usize,
                });
            }
            position = piece_end;
            chunk_start = chunk_end;
            index += 1;
        }
        pieces
    }
}

/// A finalized file.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StoredFile {
    blob: u64,
    size: u64,
    layout: ChunkLayout,
    kind: FileKind,
}

/// An upload in flight. Its chunks are already in stable memory under `blob`;
/// this records which ones arrived.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StagedUpload {
    blob: u64,
    kind: FileKind,
    file_size: u64,
    expected_chunks: u32,
    /// Hex SHA-256 the finished file must have, when the uploader declared one.
    hash: Option<String>,
    /// Length of every chunk received, by index.
    received: BTreeMap<u32, u32>,
    received_bytes: u64,
    started_at_ns: u64,
}

/// A blob whose chunks are being deleted. `indices` are the chunks still
/// stored: deleting a key that is not there costs as much as one that is.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Releasing {
    indices: Vec<u32>,
    bytes: u64,
}

/// What a new upload declares.
#[derive(Clone, Debug)]
pub struct NewUpload {
    pub file_size: u64,
    pub expected_chunks: u64,
    pub hash: Option<String>,
    pub kind: FileKind,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BeginError {
    InvalidPath,
    InvalidChunkSize,
    TooManyChunks,
    AlreadyExists,
    FileTooLarge,
    CollectionFull,
    NotFound,
    WriteOnce,
    SizeMismatch,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChunkError {
    NotStaged,
    InvalidIndex,
    AlreadyStored,
    ChunkTooLarge,
    ExceedsFileSize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FinalizeError {
    NotStaged,
    Incomplete,
    SizeMismatch,
    HashMismatch,
}

/// The key a path is stored under. Requests always carry a leading slash and
/// uploads may or may not, so both spellings name the same file, as they do
/// on a storage canister.
pub fn storage_key(path: &str) -> &str {
    path.trim_start_matches('/')
}

/// Refuses a path a request could never reach: empty, too long, carrying a
/// character URLs reserve or a control character, a `.` or `..` segment, or
/// one `http_request` answers itself.
///
/// Browsers drop dot segments and turn a backslash into a slash before the
/// request leaves, and the request path is percent-decoded once on arrival,
/// so a key with any of those would be stored but answer 404.
pub fn validate_key(key: &str) -> Result<(), BeginError> {
    if key.is_empty() || key.len() > MAX_PATH_LEN {
        return Err(BeginError::InvalidPath);
    }
    if key
        .chars()
        .any(|c| matches!(c, '?' | '#' | '\\' | '%') || c.is_control())
    {
        return Err(BeginError::InvalidPath);
    }
    if key.split('/').any(|segment| segment == "." || segment == "..") {
        return Err(BeginError::InvalidPath);
    }
    if RESERVED_PATHS.contains(&key) {
        return Err(BeginError::InvalidPath);
    }
    Ok(())
}

/// How many chunks an upload of `file_size` bytes sent in `chunk_size` pieces
/// takes. `None` is the default chunk size.
pub fn expected_chunks(file_size: u64, chunk_size: Option<u64>) -> Result<u64, BeginError> {
    let chunk_size = chunk_size.unwrap_or(MAX_CHUNK_BYTES);
    if chunk_size == 0 || chunk_size > MAX_CHUNK_BYTES {
        return Err(BeginError::InvalidChunkSize);
    }
    let count = file_size.div_ceil(chunk_size);
    if count > MAX_CHUNKS_PER_FILE {
        return Err(BeginError::TooManyChunks);
    }
    Ok(count)
}

/// Whether a file of `file_size` bytes fits, given `used` bytes already
/// counted against the collection.
pub fn check_room(used: u64, file_size: u64) -> Result<(), BeginError> {
    if file_size > MAX_FILE_BYTES {
        return Err(BeginError::FileTooLarge);
    }
    if used.saturating_add(file_size) > MAX_COLLECTION_BYTES {
        return Err(BeginError::CollectionFull);
    }
    Ok(())
}

fn hash_matches(expected: &str, digest: &[u8]) -> bool {
    expected.trim().eq_ignore_ascii_case(&hex::encode(digest))
}

/// The heap bookkeeping of a collection's built-in files.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct BuiltInStore {
    next_blob: u64,
    files: BTreeMap<String, StoredFile>,
    staged: BTreeMap<String, StagedUpload>,
    releasing: BTreeMap<u64, Releasing>,
}

impl BuiltInStore {
    /// Whether a finalized file is stored under `path`.
    pub fn holds(&self, path: &str) -> bool {
        self.files.contains_key(storage_key(path))
    }

    /// Whether an upload to `path` is in flight.
    pub fn is_staged(&self, path: &str) -> bool {
        self.staged.contains_key(storage_key(path))
    }

    /// Size and kind of the finalized file under `path`.
    pub fn file_info(&self, path: &str) -> Option<(u64, FileKind)> {
        self.files
            .get(storage_key(path))
            .map(|file| (file.size, file.kind))
    }

    /// Bytes counted against [MAX_COLLECTION_BYTES].
    pub fn used_bytes(&self) -> u64 {
        let files = self.files.values().map(|file| file.size);
        let staged = self.staged.values().map(|upload| upload.file_size);
        let releasing = self.releasing.values().map(|blob| blob.bytes);
        files
            .chain(staged)
            .chain(releasing)
            .fold(0u64, |total, bytes| total.saturating_add(bytes))
    }

    /// Whether freed chunks are still waiting to be deleted.
    pub fn has_queued_release(&self) -> bool {
        !self.releasing.is_empty()
    }

    /// Opens an upload of a new file at `path`. The declared size is counted
    /// against the collection from here on, so uploads in flight together
    /// cannot overrun the cap.
    pub fn begin_upload(
        &mut self,
        path: &str,
        upload: NewUpload,
        now_ns: u64,
    ) -> Result<(), BeginError> {
        let key = storage_key(path);
        validate_key(key)?;
        if self.files.contains_key(key) || self.staged.contains_key(key) {
            return Err(BeginError::AlreadyExists);
        }
        if upload.expected_chunks > MAX_CHUNKS_PER_FILE {
            return Err(BeginError::TooManyChunks);
        }
        check_room(self.used_bytes(), upload.file_size)?;

        let blob = self.take_blob();
        self.staged.insert(
            key.to_string(),
            StagedUpload {
                blob,
                kind: upload.kind,
                file_size: upload.file_size,
                expected_chunks: upload.expected_chunks as u32,
                hash: upload.hash,
                received: BTreeMap::new(),
                received_bytes: 0,
                started_at_ns: now_ns,
            },
        );
        Ok(())
    }

    /// Opens a re-encryption of the private file at `path`: new bytes of the
    /// same size, staged apart from the stored ones, which keep serving until
    /// finalize swaps them.
    ///
    /// A reupload already in flight for the path is dropped, so an owner can
    /// always start over. It is not held to the collection cap: it only
    /// replaces bytes the collection already holds, and refusing it would
    /// leave the file locked in re-encryption.
    pub fn begin_reupload(
        &mut self,
        path: &str,
        file_size: u64,
        expected_chunks: u64,
        hash: Option<String>,
        now_ns: u64,
    ) -> Result<(), BeginError> {
        let key = storage_key(path);
        let file = self.files.get(key).ok_or(BeginError::NotFound)?;
        if file.kind != FileKind::Private {
            return Err(BeginError::WriteOnce);
        }
        if file.size != file_size {
            return Err(BeginError::SizeMismatch);
        }
        if expected_chunks > MAX_CHUNKS_PER_FILE {
            return Err(BeginError::TooManyChunks);
        }

        self.discard_staged(key);
        let blob = self.take_blob();
        self.staged.insert(
            key.to_string(),
            StagedUpload {
                blob,
                kind: FileKind::Private,
                file_size,
                expected_chunks: expected_chunks as u32,
                hash,
                received: BTreeMap::new(),
                received_bytes: 0,
                started_at_ns: now_ns,
            },
        );
        Ok(())
    }

    /// Writes one chunk of the upload in flight at `path` to stable memory.
    ///
    /// A chunk index is taken once, as on a storage canister: the bytes are
    /// already in place, and a second copy could only disagree with them.
    pub fn store_chunk<M: Memory>(
        &mut self,
        chunks: &mut Chunks<M>,
        path: &str,
        index: u32,
        bytes: Vec<u8>,
    ) -> Result<(), ChunkError> {
        let upload = self
            .staged
            .get_mut(storage_key(path))
            .ok_or(ChunkError::NotStaged)?;
        if index >= upload.expected_chunks {
            return Err(ChunkError::InvalidIndex);
        }
        if upload.received.contains_key(&index) {
            return Err(ChunkError::AlreadyStored);
        }
        let len = bytes.len() as u64;
        if len > MAX_CHUNK_BYTES {
            return Err(ChunkError::ChunkTooLarge);
        }
        if upload.received_bytes + len > upload.file_size {
            return Err(ChunkError::ExceedsFileSize);
        }

        chunks.put(
            ChunkKey {
                blob: upload.blob,
                index,
            },
            bytes,
        );
        upload.received.insert(index, len as u32);
        upload.received_bytes += len;
        Ok(())
    }

    /// Completes the upload at `path`: every chunk present, the size as
    /// declared, and the declared hash, if any, matching. The hash is computed
    /// chunk by chunk, so the file is never assembled in memory.
    ///
    /// A refused finalize leaves the upload staged, so it can still be
    /// cancelled and its chunks freed.
    pub fn finalize<M: Memory>(
        &mut self,
        chunks: &Chunks<M>,
        path: &str,
    ) -> Result<(), FinalizeError> {
        let key = storage_key(path);
        let upload = self.staged.get(key).ok_or(FinalizeError::NotStaged)?;
        // Every index is below expected_chunks and taken once, so the count
        // alone says whether all of them arrived.
        if upload.received.len() != upload.expected_chunks as usize {
            return Err(FinalizeError::Incomplete);
        }
        if upload.received_bytes != upload.file_size {
            return Err(FinalizeError::SizeMismatch);
        }
        if let Some(expected) = &upload.hash {
            let mut hasher = Sha256::new();
            for index in 0..upload.expected_chunks {
                let chunk = chunks
                    .get(ChunkKey {
                        blob: upload.blob,
                        index,
                    })
                    .ok_or(FinalizeError::Incomplete)?;
                hasher.update(&chunk);
            }
            if !hash_matches(expected, hasher.finalize().as_slice()) {
                return Err(FinalizeError::HashMismatch);
            }
        }

        let upload = self
            .staged
            .remove(key)
            .expect("staged upload checked above");
        let lens: Vec<u32> = upload.received.values().copied().collect();
        let file = StoredFile {
            blob: upload.blob,
            size: upload.file_size,
            layout: ChunkLayout::from_lens(&lens),
            kind: upload.kind,
        };
        if let Some(old) = self.files.insert(key.to_string(), file) {
            self.queue_release(old.blob, (0..old.layout.count()).collect(), old.size);
        }
        Ok(())
    }

    /// Drops the upload in flight at `path` and queues its chunks for
    /// deletion. A finalized file at the same path is left alone.
    pub fn discard_staged(&mut self, path: &str) -> bool {
        match self.staged.remove(storage_key(path)) {
            Some(upload) => {
                let indices = upload.received.keys().copied().collect();
                self.queue_release(upload.blob, indices, upload.file_size);
                true
            }
            None => false,
        }
    }

    /// Removes the file at `path`, and any reupload of it in flight, and
    /// queues their chunks for deletion.
    pub fn discard_file(&mut self, path: &str) -> bool {
        let key = storage_key(path);
        let staged = self.discard_staged(key);
        match self.files.remove(key) {
            Some(file) => {
                self.queue_release(file.blob, (0..file.layout.count()).collect(), file.size);
                true
            }
            None => staged,
        }
    }

    /// Paths of uploads started more than `ttl_ns` before `now_ns`.
    pub fn stale_staged(&self, now_ns: u64, ttl_ns: u64) -> Vec<String> {
        self.staged
            .iter()
            .filter(|(_, upload)| upload.started_at_ns.saturating_add(ttl_ns) < now_ns)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Deletes queued chunks while `keep_going` allows. Returns whether the
    /// queue is empty; whatever is left waits for the next call.
    pub fn release<M: Memory>(
        &mut self,
        chunks: &mut Chunks<M>,
        mut keep_going: impl FnMut() -> bool,
    ) -> bool {
        while let Some(blob) = self.releasing.keys().next().copied() {
            let releasing = self.releasing.get_mut(&blob).expect("key just read");
            while let Some(index) = releasing.indices.last().copied() {
                if !keep_going() {
                    return false;
                }
                chunks.remove(ChunkKey { blob, index });
                releasing.indices.pop();
            }
            self.releasing.remove(&blob);
        }
        true
    }

    /// Bytes `offset..offset + len` of the finalized file at `path`, clamped
    /// to its end. `None` when there is no such file.
    pub fn read<M: Memory>(
        &self,
        chunks: &Chunks<M>,
        path: &str,
        offset: u64,
        len: u64,
    ) -> Option<Vec<u8>> {
        let file = self.files.get(storage_key(path))?;
        let mut bytes = Vec::new();
        for piece in file.layout.pieces(file.size, offset, len) {
            let chunk = chunks.get(ChunkKey {
                blob: file.blob,
                index: piece.index,
            })?;
            bytes.extend_from_slice(chunk.get(piece.start..piece.end)?);
        }
        Some(bytes)
    }

    fn take_blob(&mut self) -> u64 {
        let blob = self.next_blob;
        self.next_blob += 1;
        blob
    }

    fn queue_release(&mut self, blob: u64, indices: Vec<u32>, bytes: u64) {
        if !indices.is_empty() {
            self.releasing.insert(blob, Releasing { indices, bytes });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ic_stable_structures::DefaultMemoryImpl;

    const MIB: u64 = 1024 * 1024;

    fn chunks() -> Chunks<DefaultMemoryImpl> {
        Chunks::init(DefaultMemoryImpl::default())
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes).as_slice())
    }

    fn public(file_size: u64, expected_chunks: u64, hash: Option<String>) -> NewUpload {
        NewUpload {
            file_size,
            expected_chunks,
            hash,
            kind: FileKind::Public,
        }
    }

    fn private(file_size: u64, expected_chunks: u64, hash: Option<String>) -> NewUpload {
        NewUpload {
            kind: FileKind::Private,
            ..public(file_size, expected_chunks, hash)
        }
    }

    /// Uploads `bytes` to `path` in chunks of `chunk_len` and finalizes.
    fn upload(
        store: &mut BuiltInStore,
        chunks: &mut Chunks<DefaultMemoryImpl>,
        path: &str,
        bytes: &[u8],
        chunk_len: usize,
        kind: FileKind,
    ) {
        let parts: Vec<&[u8]> = bytes.chunks(chunk_len).collect();
        store
            .begin_upload(
                path,
                NewUpload {
                    file_size: bytes.len() as u64,
                    expected_chunks: parts.len() as u64,
                    hash: Some(sha256_hex(bytes)),
                    kind,
                },
                0,
            )
            .unwrap();
        for (index, part) in parts.iter().enumerate() {
            store
                .store_chunk(chunks, path, index as u32, part.to_vec())
                .unwrap();
        }
        store.finalize(chunks, path).unwrap();
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn chunk_keys_round_trip_and_sort_by_blob_then_index() {
        let key = ChunkKey {
            blob: 0x0102_0304_0506_0708,
            index: 0x0a0b_0c0d,
        };
        assert_eq!(ChunkKey::from_bytes(key.to_bytes()), key);
        assert_eq!(key.to_bytes().len(), 12);

        let keys = [
            ChunkKey {
                blob: 1,
                index: 300,
            },
            ChunkKey { blob: 2, index: 0 },
            ChunkKey { blob: 1, index: 2 },
        ];
        let mut by_bytes = keys.to_vec();
        by_bytes.sort_by(|a, b| a.to_bytes().cmp(&b.to_bytes()));
        let mut by_order = keys.to_vec();
        by_order.sort();
        assert_eq!(by_bytes, by_order);
    }

    #[test]
    fn storage_key_drops_leading_slashes() {
        assert_eq!(storage_key("/a/b.png"), "a/b.png");
        assert_eq!(storage_key("a/b.png"), "a/b.png");
        assert_eq!(storage_key("//a"), "a");
    }

    #[test]
    fn keys_a_request_cannot_reach_are_refused() {
        assert_eq!(validate_key("12/image.png"), Ok(()));
        assert_eq!(validate_key("p/0123abcd"), Ok(()));
        assert_eq!(validate_key("a..b/c"), Ok(()));
        assert_eq!(validate_key("v1.2/.hidden/file.tar.gz"), Ok(()));
        for bad in [
            "", "a/../b", "..", "a?b", "a#b", "a\nb", "a\u{7}b", "logs", "metrics", "traces",
            "a/./b.png", "./a", "a/.", ".", "a\\b.png", "x%41.png", "100%.png",
        ] {
            assert_eq!(validate_key(bad), Err(BeginError::InvalidPath), "{bad:?}");
        }
        assert_eq!(validate_key(&"a".repeat(MAX_PATH_LEN)), Ok(()));
        assert_eq!(
            validate_key(&"a".repeat(MAX_PATH_LEN + 1)),
            Err(BeginError::InvalidPath)
        );
    }

    #[test]
    fn expected_chunks_follows_the_chunk_size() {
        assert_eq!(expected_chunks(0, None), Ok(0));
        assert_eq!(expected_chunks(1, None), Ok(1));
        assert_eq!(expected_chunks(MIB, None), Ok(1));
        assert_eq!(expected_chunks(MIB + 1, None), Ok(2));
        assert_eq!(expected_chunks(10, Some(3)), Ok(4));
        assert_eq!(
            expected_chunks(10, Some(0)),
            Err(BeginError::InvalidChunkSize)
        );
        assert_eq!(
            expected_chunks(10, Some(MIB + 1)),
            Err(BeginError::InvalidChunkSize)
        );
        assert_eq!(
            expected_chunks(MAX_CHUNKS_PER_FILE, Some(1)),
            Ok(MAX_CHUNKS_PER_FILE)
        );
        assert_eq!(
            expected_chunks(MAX_CHUNKS_PER_FILE + 1, Some(1)),
            Err(BeginError::TooManyChunks)
        );
    }

    #[test]
    fn caps_bound_a_file_and_the_collection() {
        assert_eq!(check_room(0, MAX_FILE_BYTES), Ok(()));
        assert_eq!(
            check_room(0, MAX_FILE_BYTES + 1),
            Err(BeginError::FileTooLarge)
        );
        assert_eq!(check_room(MAX_COLLECTION_BYTES - 10, 10), Ok(()));
        assert_eq!(
            check_room(MAX_COLLECTION_BYTES - 10, 11),
            Err(BeginError::CollectionFull)
        );
        assert_eq!(check_room(u64::MAX, 1), Err(BeginError::CollectionFull));
    }

    #[test]
    fn uploads_in_flight_count_against_the_collection() {
        let mut store = BuiltInStore::default();
        let per_file = MAX_FILE_BYTES;
        let fits = MAX_COLLECTION_BYTES / per_file;
        for n in 0..fits {
            store
                .begin_upload(&format!("f{n}"), public(per_file, 100, None), 0)
                .unwrap();
        }
        assert_eq!(store.used_bytes(), fits * per_file);
        assert_eq!(
            store.begin_upload("one-more", public(per_file, 100, None), 0),
            Err(BeginError::CollectionFull)
        );
        // Cancelling gives the room back once the chunks are deleted.
        assert!(store.discard_staged("f0"));
        let mut chunks = chunks();
        assert!(store.release(&mut chunks, || true));
        assert_eq!(
            store.begin_upload("one-more", public(per_file, 100, None), 0),
            Ok(())
        );
    }

    #[test]
    fn layout_is_uniform_when_every_chunk_but_the_last_is_full() {
        assert_eq!(
            ChunkLayout::from_lens(&[4, 4, 2]),
            ChunkLayout::Uniform {
                chunk_len: 4,
                count: 3
            }
        );
        assert_eq!(
            ChunkLayout::from_lens(&[4, 4, 4]),
            ChunkLayout::Uniform {
                chunk_len: 4,
                count: 3
            }
        );
        assert_eq!(
            ChunkLayout::from_lens(&[]),
            ChunkLayout::Uniform {
                chunk_len: 0,
                count: 0
            }
        );
        assert_eq!(
            ChunkLayout::from_lens(&[4, 2, 4]),
            ChunkLayout::Uneven {
                lens: vec![4, 2, 4]
            }
        );
        assert_eq!(
            ChunkLayout::from_lens(&[4, 4, 0]),
            ChunkLayout::Uneven {
                lens: vec![4, 4, 0]
            }
        );
    }

    #[test]
    fn pieces_cover_a_range_across_uniform_chunks() {
        let layout = ChunkLayout::Uniform {
            chunk_len: 4,
            count: 3,
        };
        let piece = |index, start, end| Piece { index, start, end };
        assert_eq!(
            layout.pieces(10, 0, 10),
            vec![piece(0, 0, 4), piece(1, 0, 4), piece(2, 0, 2)]
        );
        assert_eq!(
            layout.pieces(10, 3, 2),
            vec![piece(0, 3, 4), piece(1, 0, 1)]
        );
        assert_eq!(layout.pieces(10, 8, 100), vec![piece(2, 0, 2)]);
        assert_eq!(layout.pieces(10, 4, 4), vec![piece(1, 0, 4)]);
        assert_eq!(layout.pieces(10, 10, 5), vec![]);
        assert_eq!(layout.pieces(10, 2, 0), vec![]);
    }

    #[test]
    fn pieces_cover_a_range_across_uneven_chunks() {
        let layout = ChunkLayout::Uneven {
            lens: vec![3, 0, 5, 2],
        };
        let piece = |index, start, end| Piece { index, start, end };
        assert_eq!(
            layout.pieces(10, 0, 10),
            vec![piece(0, 0, 3), piece(2, 0, 5), piece(3, 0, 2)]
        );
        assert_eq!(layout.pieces(10, 3, 1), vec![piece(2, 0, 1)]);
        assert_eq!(
            layout.pieces(10, 7, 3),
            vec![piece(2, 4, 5), piece(3, 0, 2)]
        );
    }

    #[test]
    fn a_finalized_file_reads_back_in_slices() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        let bytes = pattern(10_000);
        upload(
            &mut store,
            &mut chunks,
            "/doc.pdf",
            &bytes,
            1_024,
            FileKind::Public,
        );

        assert!(store.holds("doc.pdf"));
        assert!(store.holds("/doc.pdf"));
        assert_eq!(store.file_info("doc.pdf"), Some((10_000, FileKind::Public)));
        assert_eq!(store.read(&chunks, "/doc.pdf", 0, 20_000).unwrap(), bytes);
        assert_eq!(
            store.read(&chunks, "doc.pdf", 1_000, 3_000).unwrap(),
            bytes[1_000..4_000].to_vec()
        );
        assert_eq!(
            store.read(&chunks, "doc.pdf", 10_000, 5).unwrap(),
            Vec::<u8>::new()
        );
        assert_eq!(store.read(&chunks, "missing", 0, 5), None);
    }

    #[test]
    fn uneven_chunks_that_add_up_still_finalize() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        let bytes = pattern(10);
        store
            .begin_upload("a", public(10, 3, Some(sha256_hex(&bytes))), 0)
            .unwrap();
        store
            .store_chunk(&mut chunks, "a", 0, bytes[..2].to_vec())
            .unwrap();
        store
            .store_chunk(&mut chunks, "a", 1, bytes[2..9].to_vec())
            .unwrap();
        store
            .store_chunk(&mut chunks, "a", 2, bytes[9..].to_vec())
            .unwrap();
        store.finalize(&chunks, "a").unwrap();
        assert_eq!(store.read(&chunks, "a", 0, 10).unwrap(), bytes);
        assert_eq!(
            store.read(&chunks, "a", 1, 3).unwrap(),
            bytes[1..4].to_vec()
        );
    }

    #[test]
    fn chunks_are_checked_as_they_arrive() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        assert_eq!(
            store.store_chunk(&mut chunks, "a", 0, vec![1]),
            Err(ChunkError::NotStaged)
        );
        store.begin_upload("a", public(5, 2, None), 0).unwrap();
        assert_eq!(
            store.store_chunk(&mut chunks, "a", 2, vec![1]),
            Err(ChunkError::InvalidIndex)
        );
        store
            .store_chunk(&mut chunks, "a", 0, vec![1, 2, 3])
            .unwrap();
        assert_eq!(
            store.store_chunk(&mut chunks, "a", 0, vec![1, 2, 3]),
            Err(ChunkError::AlreadyStored)
        );
        assert_eq!(
            store.store_chunk(&mut chunks, "a", 1, vec![0; 3]),
            Err(ChunkError::ExceedsFileSize)
        );
        assert_eq!(
            store.store_chunk(&mut chunks, "a", 1, vec![0; MAX_CHUNK_BYTES as usize + 1]),
            Err(ChunkError::ChunkTooLarge)
        );
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn finalize_needs_every_chunk_the_size_and_the_hash() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        assert_eq!(store.finalize(&chunks, "a"), Err(FinalizeError::NotStaged));

        store
            .begin_upload("a", public(6, 2, Some(sha256_hex(b"abcdef"))), 0)
            .unwrap();
        store
            .store_chunk(&mut chunks, "a", 0, b"abc".to_vec())
            .unwrap();
        assert_eq!(store.finalize(&chunks, "a"), Err(FinalizeError::Incomplete));
        store
            .store_chunk(&mut chunks, "a", 1, b"de".to_vec())
            .unwrap();
        assert_eq!(
            store.finalize(&chunks, "a"),
            Err(FinalizeError::SizeMismatch)
        );

        store
            .begin_upload("b", public(3, 1, Some(sha256_hex(b"xyz"))), 0)
            .unwrap();
        store
            .store_chunk(&mut chunks, "b", 0, b"xyw".to_vec())
            .unwrap();
        assert_eq!(
            store.finalize(&chunks, "b"),
            Err(FinalizeError::HashMismatch)
        );
        // A refused upload stays staged, so it can be cancelled.
        assert!(store.is_staged("b"));
        assert!(!store.holds("b"));

        // The hash is compared without regard to case.
        store
            .begin_upload(
                "c",
                public(3, 1, Some(sha256_hex(b"xyz").to_uppercase())),
                0,
            )
            .unwrap();
        store
            .store_chunk(&mut chunks, "c", 0, b"xyz".to_vec())
            .unwrap();
        assert_eq!(store.finalize(&chunks, "c"), Ok(()));
    }

    #[test]
    fn an_upload_without_a_hash_finalizes_on_size_alone() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        store.begin_upload("a", public(3, 1, None), 0).unwrap();
        store
            .store_chunk(&mut chunks, "a", 0, b"xyz".to_vec())
            .unwrap();
        assert_eq!(store.finalize(&chunks, "a"), Ok(()));
        assert_eq!(store.read(&chunks, "a", 0, 3).unwrap(), b"xyz".to_vec());
    }

    #[test]
    fn an_empty_file_finalizes_with_no_chunks() {
        let mut store = BuiltInStore::default();
        let chunks = chunks();
        store
            .begin_upload("empty.txt", public(0, 0, Some(sha256_hex(b""))), 0)
            .unwrap();
        assert_eq!(store.finalize(&chunks, "empty.txt"), Ok(()));
        assert_eq!(
            store.read(&chunks, "empty.txt", 0, 10).unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn a_path_is_written_once() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        upload(
            &mut store,
            &mut chunks,
            "a.png",
            b"one",
            3,
            FileKind::Public,
        );

        assert_eq!(
            store.begin_upload("/a.png", public(3, 1, None), 0),
            Err(BeginError::AlreadyExists)
        );
        assert_eq!(
            store.begin_reupload("a.png", 3, 1, None, 0),
            Err(BeginError::WriteOnce)
        );
        store.begin_upload("b.png", public(3, 1, None), 0).unwrap();
        assert_eq!(
            store.begin_upload("b.png", private(3, 1, None), 0),
            Err(BeginError::AlreadyExists)
        );
        // Discarding an upload never touches the finalized file at its path.
        assert!(!store.discard_staged("a.png"));
        assert_eq!(store.read(&chunks, "a.png", 0, 3).unwrap(), b"one".to_vec());
    }

    #[test]
    fn a_reupload_serves_the_old_bytes_until_finalize_then_frees_them() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        let old = pattern(3_000);
        upload(
            &mut store,
            &mut chunks,
            "p/secret",
            &old,
            1_000,
            FileKind::Private,
        );
        assert_eq!(chunks.len(), 3);

        let new: Vec<u8> = old.iter().map(|b| b ^ 0xff).collect();
        assert_eq!(
            store.begin_reupload("p/secret", 2_999, 3, None, 0),
            Err(BeginError::SizeMismatch)
        );
        assert_eq!(
            store.begin_reupload("p/other", 3_000, 3, None, 0),
            Err(BeginError::NotFound)
        );
        store
            .begin_reupload("p/secret", 3_000, 2, Some(sha256_hex(&new)), 0)
            .unwrap();
        store
            .store_chunk(&mut chunks, "p/secret", 0, new[..1_500].to_vec())
            .unwrap();
        assert_eq!(store.read(&chunks, "p/secret", 0, 3_000).unwrap(), old);

        store
            .store_chunk(&mut chunks, "p/secret", 1, new[1_500..].to_vec())
            .unwrap();
        store.finalize(&chunks, "p/secret").unwrap();
        assert_eq!(store.read(&chunks, "p/secret", 0, 3_000).unwrap(), new);
        assert_eq!(chunks.len(), 5);
        assert!(store.release(&mut chunks, || true));
        assert_eq!(chunks.len(), 2);
        assert_eq!(store.read(&chunks, "p/secret", 0, 3_000).unwrap(), new);
        assert_eq!(store.used_bytes(), 3_000);
    }

    #[test]
    fn starting_a_reupload_again_drops_the_earlier_one() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        upload(
            &mut store,
            &mut chunks,
            "s",
            &pattern(10),
            10,
            FileKind::Private,
        );
        store.begin_reupload("s", 10, 1, None, 0).unwrap();
        store.store_chunk(&mut chunks, "s", 0, vec![7; 10]).unwrap();
        store.begin_reupload("s", 10, 1, None, 0).unwrap();
        assert!(store.release(&mut chunks, || true));
        assert_eq!(chunks.len(), 1);
        assert_eq!(store.read(&chunks, "s", 0, 10).unwrap(), pattern(10));
    }

    #[test]
    fn discarding_frees_the_staged_chunks() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        store.begin_upload("a", public(4 * 10, 4, None), 0).unwrap();
        for index in 0..3 {
            store
                .store_chunk(&mut chunks, "a", index, vec![1; 10])
                .unwrap();
        }
        assert_eq!(chunks.len(), 3);
        assert!(store.discard_staged("/a"));
        assert!(!store.is_staged("a"));
        assert!(store.has_queued_release());
        assert!(store.release(&mut chunks, || true));
        assert_eq!(chunks.len(), 0);
        assert_eq!(store.used_bytes(), 0);
        // The path is free again.
        store.begin_upload("a", public(1, 1, None), 0).unwrap();
    }

    #[test]
    fn discarding_a_file_frees_it_and_its_reupload() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        upload(
            &mut store,
            &mut chunks,
            "s",
            &pattern(20),
            10,
            FileKind::Private,
        );
        store.begin_reupload("s", 20, 2, None, 0).unwrap();
        store.store_chunk(&mut chunks, "s", 0, vec![0; 10]).unwrap();
        assert!(store.discard_file("/s"));
        assert!(!store.holds("s"));
        assert!(!store.is_staged("s"));
        assert!(store.release(&mut chunks, || true));
        assert_eq!(chunks.len(), 0);
        assert!(!store.discard_file("s"));
    }

    #[test]
    fn release_stops_when_the_budget_runs_out_and_resumes() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        upload(
            &mut store,
            &mut chunks,
            "a",
            &pattern(50),
            10,
            FileKind::Private,
        );
        assert!(store.discard_file("a"));

        let mut allowed = 2;
        let finished = store.release(&mut chunks, || {
            allowed -= 1;
            allowed >= 0
        });
        assert!(!finished);
        assert_eq!(chunks.len(), 3);
        assert_eq!(
            store.used_bytes(),
            50,
            "bytes count until every chunk is gone"
        );

        assert!(store.release(&mut chunks, || true));
        assert_eq!(chunks.len(), 0);
        assert_eq!(store.used_bytes(), 0);
    }

    #[test]
    fn stale_uploads_are_the_ones_started_before_the_ttl() {
        let mut store = BuiltInStore::default();
        store.begin_upload("old", public(1, 1, None), 100).unwrap();
        store.begin_upload("new", public(1, 1, None), 900).unwrap();
        assert_eq!(store.stale_staged(1_000, 500), vec!["old".to_string()]);
        assert_eq!(
            store.stale_staged(1_000, 50),
            vec!["new".to_string(), "old".to_string()]
        );
    }

    #[test]
    fn blobs_are_never_reused() {
        let mut store = BuiltInStore::default();
        let mut chunks = chunks();
        store.begin_upload("a", public(1, 1, None), 0).unwrap();
        store.store_chunk(&mut chunks, "a", 0, vec![1]).unwrap();
        store.discard_staged("a");
        // A new upload at the same path, before the old chunks are deleted,
        // must not see or collide with them.
        store.begin_upload("a", public(1, 1, None), 0).unwrap();
        store.store_chunk(&mut chunks, "a", 0, vec![2]).unwrap();
        store.finalize(&chunks, "a").unwrap();
        assert!(store.release(&mut chunks, || true));
        assert_eq!(store.read(&chunks, "a", 0, 1).unwrap(), vec![2]);
    }
}
