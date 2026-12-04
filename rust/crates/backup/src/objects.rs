//! Where backup objects go: R2 through `net::Bucket`, or memory in tests.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use mailadmin_net::{Bucket, Listed};

use crate::BackupError;

/// One pending storage answer.
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = Result<T, BackupError>> + Send + 'a>>;

/// The bucket operations a backup needs.
pub trait Objects: Send + Sync {
    /// Stores `bytes` under `key`.
    fn put<'a>(&'a self, key: &'a str, bytes: Vec<u8>) -> Pending<'a, ()>;
    /// The object, or `None`.
    fn get<'a>(&'a self, key: &'a str) -> Pending<'a, Option<Vec<u8>>>;
    /// Every object under `prefix`, in key order.
    fn list<'a>(&'a self, prefix: &'a str) -> Pending<'a, Vec<Listed>>;
    /// Removes the object.
    fn delete<'a>(&'a self, key: &'a str) -> Pending<'a, ()>;
}

fn storage(error: mailadmin_net::S3Error) -> BackupError {
    BackupError::Storage(error.to_string())
}

impl Objects for Bucket {
    fn put<'a>(&'a self, key: &'a str, bytes: Vec<u8>) -> Pending<'a, ()> {
        Box::pin(async move { Bucket::put(self, key, bytes).await.map_err(storage) })
    }

    fn get<'a>(&'a self, key: &'a str) -> Pending<'a, Option<Vec<u8>>> {
        Box::pin(async move { Bucket::get(self, key).await.map_err(storage) })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> Pending<'a, Vec<Listed>> {
        Box::pin(async move { Bucket::list(self, prefix).await.map_err(storage) })
    }

    fn delete<'a>(&'a self, key: &'a str) -> Pending<'a, ()> {
        Box::pin(async move { Bucket::delete(self, key).await.map_err(storage) })
    }
}

/// The objects below one folder of a bucket (`[backup] prefix`), so backups can share a
/// bucket with other data (the old Restic repository) without ever seeing or touching it.
pub struct Prefixed {
    inner: Arc<dyn Objects>,
    prefix: String,
}

impl Prefixed {
    /// `inner`'s objects under `prefix` (empty, or ending in `/`).
    #[must_use]
    pub fn new(inner: Arc<dyn Objects>, prefix: &str) -> Self {
        Self {
            inner,
            prefix: prefix.to_owned(),
        }
    }

    fn key(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
}

impl Objects for Prefixed {
    fn put<'a>(&'a self, key: &'a str, bytes: Vec<u8>) -> Pending<'a, ()> {
        Box::pin(async move { self.inner.put(&self.key(key), bytes).await })
    }

    fn get<'a>(&'a self, key: &'a str) -> Pending<'a, Option<Vec<u8>>> {
        Box::pin(async move { self.inner.get(&self.key(key)).await })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> Pending<'a, Vec<Listed>> {
        Box::pin(async move {
            let listed = self.inner.list(&self.key(prefix)).await?;
            Ok(listed
                .into_iter()
                .filter_map(|item| {
                    let key = item.key.strip_prefix(&self.prefix)?.to_owned();
                    Some(Listed {
                        key,
                        size: item.size,
                    })
                })
                .collect())
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> Pending<'a, ()> {
        Box::pin(async move { self.inner.delete(&self.key(key)).await })
    }
}

/// A bucket in memory, for tests.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct MemoryObjects(
    pub(crate) std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
);

#[cfg(test)]
impl MemoryObjects {
    fn with<T>(
        &self,
        work: impl FnOnce(&mut std::collections::BTreeMap<String, Vec<u8>>) -> T,
    ) -> Result<T, BackupError> {
        self.0
            .lock()
            .map(|mut objects| work(&mut objects))
            .map_err(|_| BackupError::Storage("poisoned".to_owned()))
    }
}

#[cfg(test)]
impl Objects for MemoryObjects {
    fn put<'a>(&'a self, key: &'a str, bytes: Vec<u8>) -> Pending<'a, ()> {
        let stored = self.with(|objects| {
            objects.insert(key.to_owned(), bytes);
        });
        Box::pin(async move { stored })
    }

    fn get<'a>(&'a self, key: &'a str) -> Pending<'a, Option<Vec<u8>>> {
        let found = self.with(|objects| objects.get(key).cloned());
        Box::pin(async move { found })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> Pending<'a, Vec<Listed>> {
        let found = self.with(|objects| {
            objects
                .iter()
                .filter(|(key, _)| key.starts_with(prefix))
                .map(|(key, bytes)| Listed {
                    key: key.clone(),
                    size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                })
                .collect()
        });
        Box::pin(async move { found })
    }

    fn delete<'a>(&'a self, key: &'a str) -> Pending<'a, ()> {
        let removed = self.with(|objects| {
            objects.remove(key);
        });
        Box::pin(async move { removed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_prefixed_view_sees_and_touches_only_its_folder() {
        let bucket = Arc::new(MemoryObjects::default());
        bucket
            .put("mail-admin/production/data/aa", b"restic".to_vec())
            .await
            .expect("restic");
        let native = Prefixed::new(Arc::clone(&bucket) as Arc<dyn Objects>, "native/");
        assert!(
            native.list("").await.expect("list").is_empty(),
            "the other data is invisible"
        );
        native
            .put("data/one", b"chunk".to_vec())
            .await
            .expect("put");
        let listed: Vec<String> = native
            .list("data/")
            .await
            .expect("list")
            .into_iter()
            .map(|item| item.key)
            .collect();
        assert_eq!(listed, ["data/one"]);
        assert_eq!(
            native.get("data/one").await.expect("get"),
            Some(b"chunk".to_vec())
        );
        native.delete("data/one").await.expect("delete");
        let left: Vec<String> = bucket
            .list("")
            .await
            .expect("list")
            .into_iter()
            .map(|item| item.key)
            .collect();
        assert_eq!(
            left,
            ["mail-admin/production/data/aa"],
            "the other data is untouched"
        );
    }
}
