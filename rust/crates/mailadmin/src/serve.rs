//! `mailadmin serve`: the running server. For now it receives mail on port 25; the other
//! listeners join it in later stages.

use std::error::Error;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::SenderChecker;
use mailadmin_net::{
    Changes, ConnectionLimits, DeliverySettings, LocalDelivery, SmtpServer, SmtpSettings, Storage,
    Timeouts, TlsSource,
};
use mailadmin_smtp::Limits;
use mailadmin_store::Store;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

use crate::config::{self, Config, Tls};

/// The VM has two shared vCPUs; blocking work is bounded (02-ARCHITECTURE section 3).
const WORKERS: usize = 2;
const BLOCKING_THREADS: usize = 4;
/// How long open connections may finish after `SIGTERM` (the unit waits 45 s).
const DRAIN: Duration = Duration::from_secs(30);

/// Runs `serve --config FILE` until `SIGTERM` or `SIGINT`.
pub fn run(config_path: &str) -> Result<(), Box<dyn Error>> {
    let config = config::load(Path::new(config_path))?;
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stdout)
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKERS)
        .max_blocking_threads(BLOCKING_THREADS)
        .enable_all()
        .build()?;
    runtime.block_on(serve(config))
}

async fn serve(config: Config) -> Result<(), Box<dyn Error>> {
    let store = open_store(&config)?;
    let delivery = LocalDelivery::new(
        Storage {
            store: Arc::new(Mutex::new(store)),
            spool_directory: &config.data_directory.join("spool"),
            changes: Changes::new(),
        },
        DeliverySettings {
            hostname: config.hostname.clone(),
            postmaster: config.postmaster.clone(),
        },
        SenderChecker::system(&config.hostname)?,
    )?;
    let tls = config.tls.as_ref().map(load_tls).transpose()?;
    let server = SmtpServer::new(smtp_settings(&config.hostname), delivery, tls);
    let listener = TcpListener::bind(config.smtp_listen)
        .await
        .map_err(|error| format!("cannot listen on {}: {error}", config.smtp_listen))?;
    let shutdown = shutdown_signal()?;
    tracing::info!(component = "smtp", address = %listener.local_addr()?, "listening");
    server.serve(listener, shutdown).await;
    tracing::info!(component = "smtp", "stopped");
    Ok(())
}

/// Opens the store, sets aside what an interrupted run left and makes sure the primary domain
/// exists.
fn open_store(config: &Config) -> Result<Store, Box<dyn Error>> {
    let mut store = Store::open(&config.data_directory)?;
    let report = store.repair()?;
    if report.quarantined_files > 0 {
        tracing::warn!(
            component = "store",
            files = report.quarantined_files,
            "unrecorded files were moved to quarantine"
        );
    }
    if !report.missing_files.is_empty() {
        tracing::error!(
            component = "store",
            files = report.missing_files.len(),
            "recorded messages have no file; restore them from a backup"
        );
    }
    if !report.unexpected_entries.is_empty() {
        tracing::warn!(
            component = "store",
            entries = report.unexpected_entries.len(),
            "entries the store did not create were left alone"
        );
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    store.ensure_primary_domain(&config.primary_domain, i64::try_from(now.as_secs())?)?;
    store.keep_reserve()?;
    Ok(store)
}

fn load_tls(tls: &Tls) -> Result<Arc<TlsSource>, Box<dyn Error>> {
    let read = |path: &Path| {
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
    };
    let chain = read(&tls.certificate)?;
    let key = read(&tls.key)?;
    Ok(Arc::new(TlsSource::from_pem(&chain, &key)?))
}

fn smtp_settings(hostname: &str) -> SmtpSettings {
    SmtpSettings {
        hostname: hostname.to_owned(),
        limits: Limits::default(),
        connections: ConnectionLimits::default(),
        timeouts: Timeouts::default(),
        drain: DRAIN,
    }
}

/// Completes on `SIGTERM` or `SIGINT`. The handlers are in place when this returns.
fn shutdown_signal() -> std::io::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}
