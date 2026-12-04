//! `mailadmin serve`: the running server. It receives mail on port 25, serves it over IMAP,
//! takes mail to send on 587 and hands it to the relay, and serves the dashboard on 443.

use std::error::Error;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::{PasswordHasher, SenderChecker};
use mailadmin_net::{
    Changes, ConnectionLimits, DeliverySettings, HttpsClient, ImapBackend, ImapServer,
    ImapSettings, LocalDelivery, QueueWorker, RateLimits, Sending, SignIn, SmtpServer,
    SmtpSettings, Storage, Submission, SubmissionSettings, SystemDns, Timeouts, TlsSource,
    trusted_roots,
};
use mailadmin_smtp::{Limits, Listener};
use mailadmin_store::Store;
use mailadmin_web::SecretKeys;
use mailadmin_web::backups::BackupsDesk;
use mailadmin_web::dns_setup::{DnsSetup, SetupParts, retry_setups};
use mailadmin_web::domains::{DomainsDesk, refresh_checks};
use mailadmin_web::forwarding::ForwardingDesk;
use mailadmin_web::http::{
    Boundary, BoundaryLimits, Dashboard, HttpsServer, HttpsSettings, router,
};
use mailadmin_web::mailboxes::Mailboxes;
use mailadmin_web::monitor::{Monitor, MonitorParts, run_monitors};
use mailadmin_web::recovery::RecoveryDesk;
use mailadmin_web::relay::SavedRelaySource;
use mailadmin_web::relay_desk::{DeskParts, QUOTA_LIMITS, RelayDesk};
use mailadmin_web::sign_in::Authenticator;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;

use crate::backups;
use crate::certificates::{self, Renewal, renew_certificates};
use crate::config::{self, Config, Tls};
use crate::dns_update::Updater;
use crate::secrets::{self, Secrets};
use mailadmin_backup::run_backups;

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

/// The listeners, bound and ready: failing to bind stops the start before anything runs.
struct Listeners {
    smtp: TcpListener,
    imap: Option<TcpListener>,
    submission: Option<TcpListener>,
    web: Option<TcpListener>,
}

async fn bind_optional(address: Option<SocketAddr>) -> Result<Option<TcpListener>, Box<dyn Error>> {
    match address {
        Some(address) => Ok(Some(bind(address).await?)),
        None => Ok(None),
    }
}

async fn bind(address: SocketAddr) -> Result<TcpListener, Box<dyn Error>> {
    TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}").into())
}

async fn serve(config: Config) -> Result<(), Box<dyn Error>> {
    // Only what needs a secret reads the secrets file, so a server without it starts as before.
    let secrets = if config.dns_update.is_some() || config.backup.is_some() || config.acme.is_some()
    {
        secrets::load(&secrets::service_path())?
    } else {
        Secrets::default()
    };
    let address_update = Updater::from(&config, &secrets)?;
    let store = Arc::new(Mutex::new(open_store(&config)?));
    let backups = backups::engine(&config, &secrets)?;
    let store_for_backups = Arc::clone(&store);
    let tls = config.tls.as_ref().map(load_tls).transpose()?;
    if let Some(tls) = &tls {
        certificates::adopt_saved(&config.data_directory, tls);
    }
    let renewal = match &tls {
        Some(tls) => Renewal::from(&config, &secrets, Arc::clone(tls))?,
        None => None,
    };
    let listeners = Listeners {
        smtp: bind(config.smtp_listen).await?,
        imap: bind_optional(config.imap_listen).await?,
        submission: bind_optional(config.submission_listen).await?,
        web: bind_optional(config.web_listen).await?,
    };
    // One hasher for every listener: one password hash at a time (64 MiB each).
    let hasher = Arc::new(PasswordHasher::new());
    // Made by `mailadmin bootstrap`; the dashboard needs them, the queue uses them if there.
    let keys = SecretKeys::load(&config.data_directory).map(Arc::new);
    let web = match (listeners.web, &tls) {
        (Some(listener), Some(tls)) => {
            let keys = keys.as_ref().map_err(|error| {
                format!("[web] needs the sealing keys ({error}); run `mailadmin bootstrap` first")
            })?;
            let shared = Shared {
                store: Arc::clone(&store),
                hasher: Arc::clone(&hasher),
                keys: Arc::clone(keys),
                tls: Arc::clone(tls),
            };
            Some(web_server(&config, listener, shared)?)
        }
        _ => None,
    };
    let changes = Changes::new();
    let worker = queue_worker(&config, (&store, keys.as_ref().ok()), &changes)?;
    let delivery = LocalDelivery::new(
        Storage {
            store: Arc::clone(&store),
            spool_directory: &config.data_directory.join("spool"),
            changes: changes.clone(),
        },
        DeliverySettings {
            hostname: config.hostname.clone(),
            postmaster: config.postmaster.clone(),
        },
        SenderChecker::system(&config.hostname)?,
    )?;
    let smtp = SmtpServer::new(
        smtp_settings(&config.hostname, Listener::Inbound),
        delivery,
        tls.clone(),
    );
    // One sign-in for every listener: one throttle, and one password hash at a time.
    let sign_in = SignIn::new(Arc::clone(&store), hasher);
    let submission = match (listeners.submission, &tls) {
        (Some(listener), Some(tls)) => {
            let storage = Storage {
                store: Arc::clone(&store),
                spool_directory: &config.data_directory.join("spool"),
                changes: changes.clone(),
            };
            let settings = SubmissionSettings {
                hostname: config.hostname.clone(),
                postmaster: config.postmaster.clone(),
                rate: RateLimits::default(),
            };
            let submission = Submission::new(storage, sign_in.clone(), settings)?;
            let settings = smtp_settings(&config.hostname, Listener::Submission);
            announce("submission", &listener)?;
            Some((
                SmtpServer::new(settings, submission, Some(Arc::clone(tls))),
                listener,
            ))
        }
        _ => None,
    };
    // One signal, heard by every listener.
    let (stop, stopped) = watch::channel(false);
    let shutdown = shutdown_signal()?;
    tokio::spawn(async move {
        shutdown.await;
        stop.send_replace(true);
    });
    let web = async {
        if let Some(web) = web {
            tokio::join!(
                web.server.serve(web.listener, requested(stopped.clone())),
                refresh_checks(web.domains, requested(stopped.clone())),
                retry_setups(web.dns_setup, requested(stopped.clone())),
                run_monitors(web.monitor, requested(stopped.clone()))
            );
        }
    };
    let imap = match (listeners.imap, tls) {
        (Some(listener), Some(tls)) => {
            let backend = ImapBackend {
                sign_in,
                store,
                changes,
            };
            let server = ImapServer::new(ImapSettings::default(), backend, tls);
            announce("imap", &listener)?;
            Some((server, listener))
        }
        _ => None,
    };
    announce("smtp", &listeners.smtp)?;
    let imap = async {
        if let Some((server, listener)) = imap {
            server.serve(listener, requested(stopped.clone())).await;
        }
    };
    let submission = async {
        if let Some((server, listener)) = submission {
            server.serve(listener, requested(stopped.clone())).await;
        }
    };
    let queue = async {
        if let Some(worker) = worker {
            worker.run(requested(stopped.clone())).await;
        }
    };
    let address_update = async {
        if let Some(updater) = address_update {
            tokio::select! {
                () = updater.at_start() => {}
                () = requested(stopped.clone()) => {}
            }
        }
    };
    let backups = async {
        if let Some(engine) = backups {
            run_backups(
                engine,
                Arc::clone(&store_for_backups),
                requested(stopped.clone()),
            )
            .await;
        }
    };
    let renewing = async {
        if let Some(renewal) = renewal {
            renew_certificates(renewal, requested(stopped.clone())).await;
        }
    };
    tokio::join!(
        address_update,
        backups,
        renewing,
        smtp.serve(listeners.smtp, requested(stopped.clone())),
        imap,
        submission,
        queue,
        web
    );
    tracing::info!("stopped");
    Ok(())
}

/// What the dashboard shares with the mail listeners.
struct Shared {
    store: Arc<Mutex<Store>>,
    hasher: Arc<PasswordHasher>,
    keys: Arc<SecretKeys>,
    tls: Arc<TlsSource>,
}

/// The dashboard and the background work that belongs to it.
struct Web {
    server: HttpsServer,
    listener: TcpListener,
    domains: DomainsDesk,
    dns_setup: DnsSetup,
    monitor: Monitor,
}

/// The dashboard over the shared store, hasher and certificate, with the embedded web UI.
fn web_server(
    config: &Config,
    listener: TcpListener,
    shared: Shared,
) -> Result<Web, Box<dyn Error>> {
    let owner = config
        .web_owner
        .as_ref()
        .ok_or("[web] needs an owner address")?;
    let Shared {
        store,
        hasher,
        keys,
        tls,
    } = shared;
    let auth = Authenticator::new(
        Arc::clone(&store),
        Arc::clone(&keys),
        Arc::clone(&hasher),
        owner.as_str(),
    )
    .with_email_codes(config.postmaster.as_str());
    let domains = DomainsDesk::new(
        Arc::clone(&store),
        Arc::new(SystemDns::new()?),
        (&config.primary_domain, &config.hostname),
    );
    let roots = trusted_roots()?;
    let source = SavedRelaySource::new(
        Arc::clone(&store),
        Arc::clone(&keys),
        (&config.hostname, Arc::clone(&roots)),
    );
    let recovery = RecoveryDesk::new(Arc::clone(&store), Arc::clone(&keys));
    let relay = RelayDesk::new(DeskParts {
        source,
        store: Arc::clone(&store),
        keys: Arc::clone(&keys),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        owner: owner.as_str().to_owned(),
        code_sender: config.postmaster.as_str().to_owned(),
        hostname: config.hostname.clone(),
    });
    let monitor = Monitor::new(MonitorParts {
        store: Arc::clone(&store),
        relay: relay.clone(),
        tls: Arc::clone(&tls),
        data_directory: config.data_directory.clone(),
        backups: config.backup.is_some(),
    });
    let dns_setup = DnsSetup::new(SetupParts {
        store: Arc::clone(&store),
        keys,
        relay: relay.clone(),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        mail_host: config.hostname.clone(),
    });
    let dashboard = Dashboard {
        assets: crate::ui::assets(),
        auth,
        mailboxes: Mailboxes::new(Arc::clone(&store), hasher),
        relay,
        forwarding: ForwardingDesk::new(Arc::clone(&store)),
        domains: domains.clone(),
        dns_setup: dns_setup.clone(),
        monitor: monitor.clone(),
        recovery,
        backups: BackupsDesk::new(Arc::clone(&store)),
        hostname: config.hostname.clone(),
    };
    let routes = router(
        Boundary::new(&config.hostname, BoundaryLimits::default()),
        dashboard,
    );
    let server = HttpsServer::new(HttpsSettings::default(), routes, tls);
    announce("web", &listener)?;
    Ok(Web {
        server,
        listener,
        domains,
        dns_setup,
        monitor,
    })
}

fn announce(component: &str, listener: &TcpListener) -> std::io::Result<()> {
    tracing::info!(component, address = %listener.local_addr()?, "listening");
    Ok(())
}

/// Completes once shutdown has been asked for.
async fn requested(mut stopped: watch::Receiver<bool>) {
    // A closed channel can only mean the process is going away.
    let _ = stopped.wait_for(|stop| *stop).await;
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

pub(crate) fn load_tls(tls: &Tls) -> Result<Arc<TlsSource>, Box<dyn Error>> {
    let read = |path: &Path| {
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
    };
    let chain = read(&tls.certificate)?;
    let key = read(&tls.key)?;
    Ok(Arc::new(TlsSource::from_pem(&chain, &key)?))
}

/// The worker that sends the queue through the relay saved in the dashboard (D-195);
/// `None` without the sealing keys, which `mailadmin bootstrap` creates (mail then waits in
/// the queue).
fn queue_worker(
    config: &Config,
    (store, keys): (&Arc<Mutex<Store>>, Option<&Arc<SecretKeys>>),
    changes: &Changes,
) -> Result<Option<QueueWorker>, Box<dyn Error>> {
    let Some(keys) = keys else {
        tracing::warn!(
            component = "queue",
            "no sealing keys: outbound mail waits until `mailadmin bootstrap` has run"
        );
        return Ok(None);
    };
    let relay = SavedRelaySource::new(
        Arc::clone(store),
        Arc::clone(keys),
        (&config.hostname, trusted_roots()?),
    );
    Ok(Some(QueueWorker::new(Sending {
        store: Arc::clone(store),
        relay: Arc::new(relay),
        hostname: config.hostname.clone(),
        changes: changes.clone(),
    })))
}

fn smtp_settings(hostname: &str, listener: Listener) -> SmtpSettings {
    SmtpSettings {
        hostname: hostname.to_owned(),
        limits: Limits::default(),
        connections: ConnectionLimits::default(),
        timeouts: Timeouts::default(),
        drain: DRAIN,
        listener,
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
