//! Where backup objects go: R2 through `net::Bucket`, or memory in tests.

use std::future::Future;
use std::pin::Pin;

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
