//! Build-proof checks for stage R0: each approved dependency does one real thing.

use std::error::Error;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use aws_lc_rs::digest;
use rusqlite::{Connection, backup};
use tokio_rustls::TlsConnector;

type CheckResult = Result<String, Box<dyn Error>>;

const SHA256_OF_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// Runs every check and returns a multi-line report; any failed check is an error.
pub fn run() -> CheckResult {
    let mut report = String::new();
    writeln!(report, "runtime: {}", check_runtime()?)?;
    writeln!(report, "crypto: {}", check_crypto()?)?;
    writeln!(report, "tls: {}", check_tls()?)?;
    writeln!(report, "sqlite: {}", check_sqlite()?)?;
    writeln!(report, "resident_memory_kib: {}", resident_memory_kib()?)?;
    Ok(report.trim_end().to_owned())
}

fn check_runtime() -> CheckResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let answer = runtime.block_on(async {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let _ = sender.send(42_u32);
        });
        receiver.await
    })?;
    if answer != 42 {
        return Err("tokio task returned the wrong value".into());
    }
    Ok("tokio current-thread task and timer ok".to_owned())
}

fn check_crypto() -> CheckResult {
    let hash = digest::digest(&digest::SHA256, b"abc");
    let hex: String = hash
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if hex != SHA256_OF_ABC {
        return Err(format!("SHA-256 test vector mismatch: {hex}").into());
    }
    Ok("aws-lc-rs SHA-256 test vector ok".to_owned())
}

fn check_tls() -> CheckResult {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let suites = provider.cipher_suites.len();
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    let _connector = TlsConnector::from(Arc::new(config));
    Ok(format!(
        "rustls with aws-lc-rs provider, {suites} cipher suites, TLS 1.2 and 1.3"
    ))
}

fn check_sqlite() -> CheckResult {
    let source = Connection::open_in_memory()?;
    source.execute_batch("CREATE TABLE probe (id INTEGER PRIMARY KEY, note TEXT NOT NULL);")?;
    source.execute("INSERT INTO probe (note) VALUES (?1)", ["stored"])?;

    let target_path = scratch_path();
    let outcome = backup_and_read(&source, &target_path);
    let _ = std::fs::remove_file(&target_path);
    let (note, journal_mode) = outcome?;
    if note != "stored" {
        return Err("SQLite backup did not preserve the row".into());
    }
    Ok(format!(
        "SQLite {} (bundled) in-memory, online backup to file ok, journal_mode={journal_mode}",
        rusqlite::version()
    ))
}

fn backup_and_read(
    source: &Connection,
    target_path: &PathBuf,
) -> Result<(String, String), Box<dyn Error>> {
    let mut target = Connection::open(target_path)?;
    backup::Backup::new(source, &mut target)?.run_to_completion(
        5,
        std::time::Duration::ZERO,
        None,
    )?;
    let journal_mode: String = target.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    let note: String = target.query_row("SELECT note FROM probe", [], |row| row.get(0))?;
    Ok((note, journal_mode))
}

fn scratch_path() -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    std::env::temp_dir().join(format!(
        "mailadmin-selftest-{}-{unique}.db",
        std::process::id()
    ))
}

fn resident_memory_kib() -> Result<u64, Box<dyn Error>> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let line = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .ok_or("no VmRSS line")?;
    let digits: String = line.chars().filter(char::is_ascii_digit).collect();
    Ok(digits.parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_check_passes() {
        let report = run().expect("selftest");
        for key in [
            "runtime:",
            "crypto:",
            "tls:",
            "sqlite:",
            "resident_memory_kib:",
        ] {
            assert!(report.contains(key), "missing {key} in {report}");
        }
    }

    #[test]
    fn crypto_check_detects_the_known_vector() {
        assert!(check_crypto().is_ok());
    }
}
