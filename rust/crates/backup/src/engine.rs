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
    /// The store backed up; `None` for an engine that only restores.
    store: Option<Arc<Mutex<Store>>>,
    /// One run or restore at a time: they share the staging directory, and one run's
    /// collection would delete what another has uploaded but not yet listed.
    running: tokio::sync::Mutex<()>,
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
            store: Some(store),
            running: tokio::sync::Mutex::new(()),
        }
    }

    /// An engine that only restores (a blank machine has no store yet).
    #[must_use]
    pub fn for_restore(objects: Arc<dyn Objects>, password: Secret<String>) -> Self {
        Self {
            objects,
            password,
            data_directory: PathBuf::new(),
            store: None,
            running: tokio::sync::Mutex::new(()),
        }
    }

    /// One run at `now` (Unix time).
    pub async fn back_up(&self, now: i64) -> Result<BackupReport, BackupError> {
        let _running = self.running.lock().await;
        let vault = self.vault_or_create().await?;
        // Retention first too: what failed runs left and expired days free space before the
        // cap is checked.
        let (early_snapshots, early_objects) = self.retain(&vault, now).await?;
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
        report.removed_snapshots = early_snapshots;
        report.removed_objects = early_objects;
        // An unverified snapshot must not cost the day's earlier, good one.
        if report.verified {
            let (snapshots, objects) = self.retain(&vault, now).await?;
            report.removed_snapshots += snapshots;
            report.removed_objects += objects;
        }
        Ok(report)
    }

    /// The bucket's keys from its `config`; never creates one.
    pub(crate) async fn vault(&self) -> Result<Vault, BackupError> {
        let bytes =
            self.objects.get(CONFIG).await?.ok_or_else(|| {
                BackupError::Storage("the bucket has no backup config".to_owned())
            })?;
        let config: VaultConfig =
            serde_json::from_slice(&bytes).map_err(|_| BackupError::Damaged)?;
        let password = self.password.clone();
        blocking(move || Vault::open(&password, &config)).await
    }

    /// The keys, with a new `config` only for an empty bucket: a lost `config` must never be
    /// replaced, since the old snapshots could then never be opened again.
    async fn vault_or_create(&self) -> Result<Vault, BackupError> {
        if self.objects.get(CONFIG).await?.is_some() {
            return self.vault().await;
        }
        if !self.objects.list("").await?.is_empty() {
            return Err(BackupError::Damaged);
        }
        let password = self.password.clone();
        let (vault, config) = blocking(move || Vault::create(&password)).await?;
        let bytes = serde_json::to_vec(&config).map_err(|_| BackupError::Crypto)?;
        self.objects.put(CONFIG, bytes).await?;
        Ok(vault)
    }

    /// The database copied into `staging` and the files it refers to.
    async fn capture(&self, staging: &Path) -> Result<Vec<String>, BackupError> {
        let store = self
            .store
            .clone()
            .ok_or_else(|| BackupError::Local("no store to back up".to_owned()))?;
        let staging = staging.to_owned();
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
            match self.store_file(vault, &path, &mut uploads).await? {
                Some((size, chunks)) => manifest.files.push(FileEntry {
                    path: name,
                    size,
                    chunks,
                }),
                // Without the key file the restored secrets and archives cannot be opened.
                None if name == KEY_FILE => {
                    return Err(BackupError::Local("the key file is missing".to_owned()));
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

    /// Uploads the chunks of the file at `path` the bucket does not have, reading one chunk
    /// at a time; returns its size and chunk ids, or `None` if the file is gone.
    async fn store_file(
        &self,
        vault: &Vault,
        path: &Path,
        uploads: &mut Uploads,
    ) -> Result<Option<(u64, Vec<String>)>, BackupError> {
        let Some(mut file) = open_file(path).await? else {
            return Ok(None);
        };
        let (mut size, mut ids) = (0, Vec::new());
        loop {
            let (returned, chunk) = read_chunk(file).await?;
            file = returned;
            // An empty file still has one (empty) chunk, so it is restored.
            if chunk.is_empty() && !ids.is_empty() {
                return Ok(Some((size, ids)));
            }
            size += u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            let full = chunk.len() == CHUNK_BYTES;
            ids.push(self.store_chunk(vault, &chunk, uploads).await?);
            if !full {
                return Ok(Some((size, ids)));
            }
        }
    }

    /// Uploads one chunk unless the bucket has it; returns its id.
    async fn store_chunk(
        &self,
        vault: &Vault,
        chunk: &[u8],
        uploads: &mut Uploads,
    ) -> Result<String, BackupError> {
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
        Ok(id)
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
        let ids = self.snapshot_ids().await?;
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

    /// The snapshots in the bucket, oldest first; other keys there are not ours and ignored.
    pub async fn snapshot_ids(&self) -> Result<Vec<String>, BackupError> {
        Ok(self
            .objects
            .list(SNAPSHOTS)
            .await?
            .into_iter()
            .filter_map(|item| item.key.strip_prefix(SNAPSHOTS).map(str::to_owned))
            .filter(|id| snapshot_time(id).is_some())
            .collect())
    }

    /// The newest snapshot's id at `now`, if any; one dated more than a day ahead (a clock
    /// that jumped) is not taken.
    pub async fn latest(&self, now: i64) -> Result<Option<String>, BackupError> {
        Ok(self
            .snapshot_ids()
            .await?
            .into_iter()
            .filter(|id| snapshot_time(id).is_some_and(|time| time <= now + DAY))
            .max())
    }

    /// Waits for a run in progress, for restore.
    pub(crate) async fn exclusive(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.running.lock().await
    }
}

/// Snapshot ids are the Unix time, zero-padded to 12 digits, so key order is time order.
fn snapshot_id(now: i64) -> String {
    format!("{now:012}")
}

/// The time of a snapshot id, if it is one.
fn snapshot_time(id: &str) -> Option<i64> {
    let digits = id.len() == 12 && id.bytes().all(|byte| byte.is_ascii_digit());
    digits.then(|| id.parse().ok()).flatten()
}

/// The ids to keep: the newest of each Dhaka day, for the seven newest days. One dated more
/// than a day ahead (a clock that jumped) is not kept.
fn kept_snapshots(ids: &[String], now: i64) -> BTreeSet<String> {
    let mut days: Vec<(i64, &String)> = Vec::new();
    let mut kept = BTreeSet::new();
    for id in ids {
        if let Some(time) = snapshot_time(id).filter(|time| *time <= now + DAY) {
            days.push(((time + DHAKA_OFFSET).div_euclid(DAY), id));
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

async fn open_file(path: &Path) -> Result<Option<std::fs::File>, BackupError> {
    let path = path.to_owned();
    blocking(move || match std::fs::File::open(&path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(local(error)),
    })
    .await
}

/// The next chunk of `file` (shorter than `CHUNK_BYTES` only at the end), and the file back.
async fn read_chunk(file: std::fs::File) -> Result<(std::fs::File, Vec<u8>), BackupError> {
    use std::io::Read as _;
    blocking(move || {
        let mut chunk = Vec::with_capacity(CHUNK_BYTES);
        let limit = u64::try_from(CHUNK_BYTES).unwrap_or(u64::MAX);
        let mut reader = (&file).take(limit);
        reader.read_to_end(&mut chunk).map_err(local)?;
        Ok((file, chunk))
    })
    .await
}

/// Unix time now.
pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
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
        let future = snapshot_id(now + 400 * DAY);
        assert!(
            !kept_snapshots(&[future], now)
                .iter()
                .any(|id| id.ends_with('0'))
        );
        assert_eq!(snapshot_time("zz"), None);
        assert_eq!(snapshot_time("1796342400"), None);
    }
}
