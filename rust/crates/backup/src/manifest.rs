//! A snapshot's manifest: every file with its size and the ids of its 4 MiB chunks. Stored
//! sealed at `snapshots/<id>`, where the id is the snapshot's Unix time in 12 digits.

use serde::{Deserialize, Serialize};

/// The manifest format version.
pub const MANIFEST_FORMAT: u32 = 1;

/// One file of the data directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Relative to the data directory, for example `mail/a@b/0f1e...`.
    pub path: String,
    /// Bytes.
    pub size: u64,
    /// The object ids of its chunks, in order.
    pub chunks: Vec<String>,
}

/// What a snapshot holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// `MANIFEST_FORMAT`.
    pub format: u32,
    /// The Unix time in 12 digits, for example `001796342400`.
    pub id: String,
    /// Unix time the database was copied.
    pub cutoff: i64,
    /// The program's version.
    pub app_version: String,
    /// The files.
    pub files: Vec<FileEntry>,
    /// Files the database refers to that were gone when they were read.
    pub missing: Vec<String>,
}

impl Manifest {
    /// Every chunk id, possibly repeated.
    pub fn chunks(&self) -> impl Iterator<Item = &String> {
        self.files.iter().flat_map(|file| file.chunks.iter())
    }
}
