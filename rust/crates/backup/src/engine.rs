//! One backup run (02 section 11): copy the database online, upload every chunk the bucket does
//! not have yet, write the sealed manifest, read it back and check a sample of objects, then
//! keep one snapshot per Dhaka day for seven days and delete objects no kept snapshot uses.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_core::Secret;
use mailadmin_store::{DATABASE_FILE, Store};

use crate::manifest::{FileEntry, MANIFEST_FORMAT, Manifest};
use crate::objects::Objects;
use crate::{BackupError, Vault, VaultConfig};

/// Chunks are at most this long, so no object is large in memory.
const CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// The bucket may hold this much at most (the old `deployment.json` cap).
const BUCKET_CAP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The sealing key file in the data directory (`web::SecretKeys`); without it the restored
/// database's sealed secrets and the deleted-mailbox archives cannot be opened (D-191).
const KEY_FILE: &str = "keys";
const STAGING: &str = "backup-staging";
const CONFIG: &str = "config";
pub(crate) const DATA: &str = "data/";
pub(crate) const SNAPSHOTS: &str = "snapshots/";
/// Objects read back after each run besides the database's.
const VERIFY_SAMPLE: usize = 32;
/// Days kept, one snapshot each (Asia/Dhaka, UTC+6, as the old 03:00 schedule).
const DAYS_KEPT: usize = 7;
const DHAKA_OFFSET: i64 = 6 * 3600;
const DAY: i64 = 86_400;
/// Sealing adds the nonce and the tag.
const SEAL_OVERHEAD: u64 = 28;

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupReport {
    /// The snapshot written.
    pub snapshot: String,
    /// Files in it.
    pub files: usize,
    /// Files the database refers to that were gone.
    pub missing: usize,
    /// New objects uploaded.
    pub uploaded_objects: usize,
    /// Their sealed bytes.
    pub uploaded_bytes: u64,
    /// The manifest and the sample read back correctly.
    pub verified: bool,
    /// Older snapshots removed by retention.
    pub removed_snapshots: usize,
    /// Objects no kept snapshot uses, removed.
    pub removed_objects: usize,
}

/// Backups of one data directory into one bucket.
pub struct Engine {
    objects: Arc<dyn Objects>,
    password: Secret<String>,
    data_directory: PathBuf,
    store: Arc<Mutex<Store>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Engine")
    }
}

/// What the bucket holds while a run uploads.
struct Uploads {
    known: HashSet<String>,
    stored_bytes: u64,
    objects: usize,
    bytes: u64,
}

impl Engine {
    /// Backups of `store` (in `data_directory`) into `objects`, sealed with `password`.
    #[must_use]
    pub fn new(
        objects: Arc<dyn Objects>,
        password: Secret<String>,
        (data_directory, store): (PathBuf, Arc<Mutex<Store>>),
    ) -> Self {
        Self {
            objects,
            password,
            data_directory,
            store,
        }
    }

    /// One run at `now` (Unix time).
    pub async fn back_up(&self, now: i64) -> Result<BackupReport, BackupError> {
        let vault = self.vault().await?;
        let staging = self.data_directory.join(STAGING);
        let captured = self.capture(&staging).await;
        let outcome = match captured {
            Ok(files) => self.upload(&vault, &staging, (files, now)).await,
            Err(error) => Err(error),
        };
        // The staging copy holds the whole database; it never stays.
        let _ = std::fs::remove_dir_all(&staging);
        let (manifest, mut report) = outcome?;
        report.verified = self.verify(&vault, &manifest).await?;
        let (snapshots, objects) = self.retain(&vault, now).await?;
        report.removed_snapshots = snapshots;
        report.removed_objects = objects;
        Ok(report)
    }

    /// The bucket's keys; a new bucket gets a `config` first.
    pub(crate) async fn vault(&self) -> Result<Vault, BackupError> {
        let password = self.password.clone();
        match self.objects.get(CONFIG).await? {
            Some(bytes) => {
                let config: VaultConfig =
                    serde_json::from_slice(&bytes).map_err(|_| BackupError::Damaged)?;
                blocking(move || Vault::open(&password, &config)).await
            }
            None => {
                let (vault, config) = blocking(move || Vault::create(&password)).await?;
                let bytes = serde_json::to_vec(&config).map_err(|_| BackupError::Crypto)?;
                self.objects.put(CONFIG, bytes).await?;
                Ok(vault)
            }
        }
    }

    /// The database copied into `staging` and the files it refers to.
    async fn capture(&self, staging: &Path) -> Result<Vec<String>, BackupError> {
        let (store, staging) = (Arc::clone(&self.store), staging.to_owned());
        blocking(move || {
            let _ = std::fs::remove_dir_all(&staging);
            std::fs::create_dir(&staging).map_err(local)?;
            let store = store.lock().unwrap_or_else(PoisonError::into_inner);
            store
                .snapshot_to(&staging.join(DATABASE_FILE))
                .map_err(|error| BackupError::Local(error.to_string()))
        })
        .await
    }

    /// Uploads what is new and writes the manifest.
    async fn upload(
        &self,
        vault: &Vault,
        staging: &Path,
        (referenced, now): (Vec<String>, i64),
    ) -> Result<(Manifest, BackupReport), BackupError> {
        let listed = self.objects.list(DATA).await?;
        let mut uploads = Uploads {
            known: listed.iter().map(|item| item.key.clone()).collect(),
            stored_bytes: listed.iter().map(|item| item.size).sum(),
            objects: 0,
            bytes: 0,
        };
        let mut sources = vec![
            (staging.join(DATABASE_FILE), DATABASE_FILE.to_owned()),
            (self.data_directory.join(KEY_FILE), KEY_FILE.to_owned()),
        ];
        sources.extend(
            referenced
                .into_iter()
                .map(|path| (self.data_directory.join(&path), path)),
        );
        let mut manifest = Manifest {
            format: MANIFEST_FORMAT,
            id: snapshot_id(now),
            cutoff: now,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            files: Vec::new(),
            missing: Vec::new(),
        };
        for (path, name) in sources {
            match read_file(&path).await? {
                Some(bytes) => {
                    let chunks = self.store_chunks(vault, &bytes, &mut uploads).await?;
                    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                    manifest.files.push(FileEntry {
                        path: name,
                        size,
                        chunks,
                    });
                }
                None => manifest.missing.push(name),
            }
        }
        self.write_manifest(vault, &manifest).await?;
        let report = BackupReport {
            snapshot: manifest.id.clone(),
            files: manifest.files.len(),
            missing: manifest.missing.len(),
            uploaded_objects: uploads.objects,
            uploaded_bytes: uploads.bytes,
            ..BackupReport::default()
        };
        Ok((manifest, report))
    }

    /// Uploads the chunks of `bytes` the bucket does not have; returns their ids.
    async fn store_chunks(
        &self,
        vault: &Vault,
        bytes: &[u8],
        uploads: &mut Uploads,
    ) -> Result<Vec<String>, BackupError> {
        // An empty file still has one (empty) chunk, so it is restored.
        let pieces: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes.chunks(CHUNK_BYTES).collect()
        };
        let mut ids = Vec::new();
        for chunk in pieces {
            let id = vault.object_id(chunk);
            let key = format!("{DATA}{id}");
            if !uploads.known.contains(&key) {
                let size = u64::try_from(chunk.len()).unwrap_or(u64::MAX) + SEAL_OVERHEAD;
                if uploads.stored_bytes + size > BUCKET_CAP_BYTES {
                    return Err(BackupError::OverBudget);
                }
                self.objects.put(&key, vault.seal(chunk, &id)?).await?;
                uploads.stored_bytes += size;
                uploads.objects += 1;
                uploads.bytes += size;
                uploads.known.insert(key);
            }
            ids.push(id);
        }
        Ok(ids)
    }

    async fn write_manifest(&self, vault: &Vault, manifest: &Manifest) -> Result<(), BackupError> {
        let key = format!("{SNAPSHOTS}{}", manifest.id);
        let plain = serde_json::to_vec(manifest).map_err(|_| BackupError::Crypto)?;
        self.objects.put(&key, vault.seal(&plain, &key)?).await
    }

    /// The manifest of snapshot `id`.
    pub(crate) async fn manifest(&self, vault: &Vault, id: &str) -> Result<Manifest, BackupError> {
        let key = format!("{SNAPSHOTS}{id}");
        let sealed = self
            .objects
            .get(&key)
            .await?
            .ok_or_else(|| BackupError::Storage(format!("no snapshot {id}")))?;
        let plain = vault.open_sealed(&sealed, &key)?;
        let manifest: Manifest =
            serde_json::from_slice(&plain).map_err(|_| BackupError::Damaged)?;
        if manifest.format == MANIFEST_FORMAT && manifest.id == id {
            Ok(manifest)
        } else {
            Err(BackupError::Damaged)
        }
    }

    /// One chunk, opened and checked against its id.
    pub(crate) async fn chunk(&self, vault: &Vault, id: &str) -> Result<Vec<u8>, BackupError> {
        let sealed = self
            .objects
            .get(&format!("{DATA}{id}"))
            .await?
            .ok_or(BackupError::Damaged)?;
        vault.open_object(&sealed, id)
    }

    /// Reads the manifest back, then every database chunk and a random sample of the rest.
    async fn verify(&self, vault: &Vault, written: &Manifest) -> Result<bool, BackupError> {
        if self.manifest(vault, &written.id).await? != *written {
            return Ok(false);
        }
        let mut sample: Vec<&String> = written
            .files
            .iter()
            .filter(|file| file.path == DATABASE_FILE)
            .flat_map(|file| file.chunks.iter())
            .collect();
        let others: Vec<&String> = written
            .files
            .iter()
            .filter(|file| file.path != DATABASE_FILE)
            .flat_map(|file| file.chunks.iter())
            .collect();
        sample.extend(pick(&others, VERIFY_SAMPLE)?);
        for id in sample {
            if self.chunk(vault, id).await.is_err() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Keeps the newest snapshot of each of the last seven Dhaka days; then deletes objects no
    /// kept snapshot uses. A kept manifest that cannot be read stops the deletion of objects.
    async fn retain(&self, vault: &Vault, now: i64) -> Result<(usize, usize), BackupError> {
        let ids: Vec<String> = self
            .objects
            .list(SNAPSHOTS)
            .await?
            .into_iter()
            .filter_map(|item| item.key.strip_prefix(SNAPSHOTS).map(str::to_owned))
            .collect();
        let kept = kept_snapshots(&ids, now);
        let mut removed = 0;
        for id in ids.iter().filter(|id| !kept.contains(*id)) {
            self.objects.delete(&format!("{SNAPSHOTS}{id}")).await?;
            removed += 1;
        }
        let mut used = HashSet::new();
        for id in &kept {
            used.extend(self.manifest(vault, id).await?.chunks().cloned());
        }
        let mut deleted = 0;
        for item in self.objects.list(DATA).await? {
            let id = item.key.strip_prefix(DATA).unwrap_or_default();
            if !used.contains(id) {
                self.objects.delete(&item.key).await?;
                deleted += 1;
            }
        }
        Ok((removed, deleted))
    }

    /// The snapshots in the bucket, oldest first.
    pub async fn snapshot_ids(&self) -> Result<Vec<String>, BackupError> {
        Ok(self
            .objects
            .list(SNAPSHOTS)
            .await?
            .into_iter()
            .filter_map(|item| item.key.strip_prefix(SNAPSHOTS).map(str::to_owned))
            .collect())
    }

    /// The newest snapshot's id, if any.
    pub async fn latest(&self) -> Result<Option<String>, BackupError> {
        Ok(self.snapshot_ids().await?.into_iter().max())
    }
}

/// Snapshot ids are the Unix time, zero-padded, so key order is time order.
fn snapshot_id(now: i64) -> String {
    format!("{now:012}")
}

/// The ids to keep: the newest of each Dhaka day, for the seven newest days. Ids that are not
/// times are kept (not ours to judge).
fn kept_snapshots(ids: &[String], now: i64) -> BTreeSet<String> {
    let mut days: Vec<(i64, &String)> = Vec::new();
    let mut kept = BTreeSet::new();
    for id in ids {
        match id.parse::<i64>() {
            Ok(time) if time <= now => days.push(((time + DHAKA_OFFSET).div_euclid(DAY), id)),
            _ => {
                kept.insert(id.clone());
            }
        }
    }
    days.sort();
    let mut newest_per_day: Vec<&String> = Vec::new();
    for (index, (day, id)) in days.iter().enumerate() {
        let last_of_day = days.get(index + 1).is_none_or(|(next, _)| next != day);
        if last_of_day {
            newest_per_day.push(id);
        }
    }
    kept.extend(
        newest_per_day
            .iter()
            .rev()
            .take(DAYS_KEPT)
            .map(|id| (*id).clone()),
    );
    kept
}

/// Up to `count` items chosen at random.
fn pick<'a>(items: &[&'a String], count: usize) -> Result<Vec<&'a String>, BackupError> {
    if items.len() <= count {
        return Ok(items.to_vec());
    }
    let mut chosen = Vec::with_capacity(count);
    let random = SystemRandom::new();
    for _ in 0..count {
        let mut bytes = [0_u8; 8];
        random.fill(&mut bytes).map_err(|_| BackupError::Crypto)?;
        let index = usize::try_from(u64::from_le_bytes(bytes) % items.len() as u64).unwrap_or(0);
        chosen.extend(items.get(index));
    }
    Ok(chosen)
}

async fn read_file(path: &Path) -> Result<Option<Vec<u8>>, BackupError> {
    let path = path.to_owned();
    blocking(move || match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(local(error)),
    })
    .await
}

pub(crate) fn local(error: std::io::Error) -> BackupError {
    BackupError::Local(error.to_string())
}

/// Runs blocking work (hashing, files, the store) on the blocking pool.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BackupError> + Send + 'static,
) -> Result<T, BackupError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| BackupError::Local("task failed".to_owned()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(times: &[i64]) -> Vec<String> {
        times.iter().map(|time| snapshot_id(*time)).collect()
    }

    #[test]
    fn retention_keeps_the_newest_of_each_of_seven_dhaka_days() {
        // 2026-12-03 21:00 UTC is already 12-04 in Dhaka.
        let base = 1_796_342_400; // 2026-12-03 00:00 UTC
        let mut times: Vec<i64> = (0..10).map(|day| base - day * DAY + 3600).collect();
        times.push(base + 21 * 3600);
        times.push(base + 2 * 3600);
        let now = base + 22 * 3600;
        let kept = kept_snapshots(&ids(&times), now);
        assert_eq!(kept.len(), DAYS_KEPT);
        assert!(kept.contains(&snapshot_id(base + 21 * 3600)));
        assert!(kept.contains(&snapshot_id(base + 2 * 3600)));
        assert!(!kept.contains(&snapshot_id(base + 3600)));
        assert!(!kept.contains(&snapshot_id(base - 9 * DAY + 3600)));
        let odd = kept_snapshots(&["not-a-time".to_owned()], now);
        assert!(odd.contains("not-a-time"));
    }
}
