//! `mailadmin serve`: the running server. It receives mail on port 25, serves it over IMAP,
//! takes mail to send on 587 and hands it to the relay, and serves the dashboard on 443.

use std::error::Error;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::{PasswordHasher, SenderChecker};
use mailadmin_net::{
    Changes, ConnectionLimits, DeliverySettings, GoogleMetadata, HttpsClient, HttpsLimits,
    ImapBackend, ImapServer, ImapSettings, LocalDelivery, QueueWorker, RateLimits, Sending, SignIn,
    SmtpServer, SmtpSettings, Storage, Submission, SubmissionSettings, SystemDns, Timeouts,
    TlsSource, trusted_roots,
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
use crate::certificates::{self, Renewal, RenewalParts, renew_certificates};
use crate::config::{self, Config, Tls};
use crate::dns_update::Updater;
use crate::secrets::{self, Secrets};
use crate::settings::Settings;
use crate::setup_mode::{RestartRequested, serve_setup};
use mailadmin_backup::run_backups;
use mailadmin_web::mail_index::run_indexer;
use mailadmin_web::site_setup::{SiteSetup, SiteSetupParts};
use mailadmin_web::webmail::{Webmail, WebmailParts};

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
    let mut store = open_store(&config)?;
    // Made by `mailadmin bootstrap`; the dashboard needs them, the queue uses them if there.
    let keys = SecretKeys::load(&config.data_directory).map(Arc::new);
    let now = unix_now()?;
    let settings = Settings::resolve(
        &mut store,
        keys.as_ref().ok().map(|keys| &**keys),
        (&config, &secrets),
        now,
    )?;
    let Some(settings) = settings else {
        let keys = keys.map_err(|error| {
            format!("setup needs the sealing keys ({error}); run `mailadmin bootstrap` first")
        })?;
        return serve_setup(&config, (store, keys), shutdown_signal()?).await;
    };
    store.ensure_primary_domain(&settings.site.primary_domain, now)?;
    let site = &settings.site;
    let store = Arc::new(Mutex::new(store));
    let address_update = match (&settings.cloudflare, settings.dns_update) {
        (Some((zone, token)), true) => Some(
            Updater::from_parts((zone, token.clone()), &site.mail_host)?
                .with_also(std::slice::from_ref(&site.admin_host)),
        ),
        _ => None,
    };
    let backups = settings
        .backup
        .as_ref()
        .map(|(backup, keys)| backups::engine_with((backup, keys), &config.data_directory))
        .transpose()?;
    let store_for_backups = Arc::clone(&store);
    // Until setup is finished a throwaway certificate stands in for the real one.
    let tls = certificates::serving_certificate(&config, !settings.finished)?.map(|(tls, _)| tls);
    let renewal = match (&tls, settings.acme, &settings.cloudflare) {
        (Some(tls), Some(service), Some((zone, token))) => {
            let parts = RenewalParts {
                service,
                cloudflare: (zone, token.clone()),
                hosts: vec![site.mail_host.clone(), site.admin_host.clone()],
                data_directory: &config.data_directory,
            };
            Some(Renewal::from_parts(parts, Arc::clone(tls))?)
        }
        _ => None,
    };
    let listeners = Listeners {
        smtp: bind(config.smtp_listen).await?,
        imap: bind_optional(config.imap_listen).await?,
        submission: bind_optional(config.submission_listen).await?,
        web: bind_optional(config.web_listen).await?,
    };
    // One hasher for every listener: one password hash at a time (64 MiB each).
    let hasher = Arc::new(PasswordHasher::new());
    let changes = Changes::new();
    // One signal, heard by every listener and the webmail's live updates.
    let (stop, stopped) = watch::channel(false);
    // One sign-in for every listener and the webmail: one throttle, one password hash at a time.
    let sign_in = SignIn::new(Arc::clone(&store), Arc::clone(&hasher));
    // One submission for port 587 and the webmail: one sending rate per account.
    let submission = Submission::new(
        Storage {
            store: Arc::clone(&store),
            spool_directory: &config.data_directory.join("spool"),
            changes: changes.clone(),
        },
        sign_in.clone(),
        SubmissionSettings {
            hostname: site.mail_host.clone(),
            postmaster: site.postmaster.clone(),
            rate: RateLimits::default(),
        },
    )?;
    // Set when setup is finished, so the server restarts answering by its names only.
    let (restart, _) = watch::channel(false);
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
                restart: restart.clone(),
                mail: (
                    sign_in.clone(),
                    submission.clone(),
                    changes.clone(),
                    stopped.clone(),
                ),
            };
            Some(web_server((&config, &settings), listener, shared)?)
        }
        _ => None,
    };
    let worker = queue_worker(&site.mail_host, (&store, keys.as_ref().ok()), &changes)?;
    let delivery = LocalDelivery::new(
        Storage {
            store: Arc::clone(&store),
            spool_directory: &config.data_directory.join("spool"),
            changes: changes.clone(),
        },
        DeliverySettings {
            hostname: site.mail_host.clone(),
            postmaster: site.postmaster.clone(),
        },
        SenderChecker::system(&site.mail_host)?,
    )?;
    let smtp = SmtpServer::new(
        smtp_settings(&site.mail_host, Listener::Inbound),
        delivery,
        tls.clone(),
    );
    let submission = match (listeners.submission, &tls) {
        (Some(listener), Some(tls)) => {
            let listener_settings = smtp_settings(&site.mail_host, Listener::Submission);
            announce("submission", &listener)?;
            Some((
                SmtpServer::new(listener_settings, submission, Some(Arc::clone(tls))),
                listener,
            ))
        }
        _ => None,
    };
    let shutdown = shutdown_signal()?;
    let mut finished = restart.subscribe();
    tokio::spawn(async move {
        tokio::select! {
            () = shutdown => {}
            _ = finished.wait_for(|finished| *finished) => {}
        }
        stop.send_replace(true);
    });
    let web = async {
        if let Some(web) = web {
            tokio::join!(
                web.server.serve(web.listener, requested(stopped.clone())),
                refresh_checks(web.domains, requested(stopped.clone())),
                retry_setups(web.dns_setup, requested(stopped.clone())),
                run_indexer(web.store, requested(stopped.clone())),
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
    if *restart.borrow() {
        return Err(Box::new(RestartRequested));
    }
    Ok(())
}

/// What the dashboard shares with the mail listeners.
struct Shared {
    store: Arc<Mutex<Store>>,
    hasher: Arc<PasswordHasher>,
    keys: Arc<SecretKeys>,
    tls: Arc<TlsSource>,
    /// Set when setup is finished: the server restarts to answer by its names only.
    restart: watch::Sender<bool>,
    /// The mail listeners' sign-in, port 587's submission, the change signal and the stop
    /// signal, which the webmail shares.
    mail: (SignIn, Submission, Changes, watch::Receiver<bool>),
}

/// The dashboard and the background work that belongs to it.
struct Web {
    server: HttpsServer,
    listener: TcpListener,
    domains: DomainsDesk,
    dns_setup: DnsSetup,
    monitor: Monitor,
    /// For the webmail's indexer.
    store: Arc<Mutex<Store>>,
}

/// The dashboard over the shared store, hasher and certificate, with the embedded web UI.
fn web_server(
    (config, settings): (&Config, &Settings),
    listener: TcpListener,
    shared: Shared,
) -> Result<Web, Box<dyn Error>> {
    let site = &settings.site;
    let owner = site.owner.as_ref().ok_or("[web] needs an owner address")?;
    let Shared {
        store,
        hasher,
        keys,
        tls,
        restart,
        mail: (sign_in, submission, changes, stopping),
    } = shared;
    let auth = Authenticator::new(
        Arc::clone(&store),
        Arc::clone(&keys),
        Arc::clone(&hasher),
        owner.as_str(),
    )
    .with_email_codes(site.postmaster.as_str());
    let domains = DomainsDesk::new(
        Arc::clone(&store),
        Arc::new(SystemDns::new()?),
        (&site.primary_domain, &site.mail_host),
    );
    let roots = trusted_roots()?;
    let source = SavedRelaySource::new(
        Arc::clone(&store),
        Arc::clone(&keys),
        (&site.mail_host, Arc::clone(&roots)),
    );
    let recovery = RecoveryDesk::new(Arc::clone(&store), Arc::clone(&keys));
    let relay = RelayDesk::new(DeskParts {
        source,
        store: Arc::clone(&store),
        keys: Arc::clone(&keys),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        owner: owner.as_str().to_owned(),
        code_sender: site.postmaster.as_str().to_owned(),
        hostname: site.mail_host.clone(),
    });
    let monitor = Monitor::new(MonitorParts {
        store: Arc::clone(&store),
        relay: relay.clone(),
        tls: Arc::clone(&tls),
        data_directory: config.data_directory.clone(),
        backups: settings.backup.is_some(),
    });
    let dns_setup = DnsSetup::new(SetupParts {
        store: Arc::clone(&store),
        keys: Arc::clone(&keys),
        relay: relay.clone(),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        mail_host: site.mail_host.clone(),
    });
    let relay_for_setup = relay.clone();
    let mailboxes = Mailboxes::new(Arc::clone(&store), hasher);
    let dashboard = Dashboard {
        assets: crate::ui::assets(),
        auth,
        mailboxes: mailboxes.clone(),
        relay,
        forwarding: ForwardingDesk::new(Arc::clone(&store)),
        domains: domains.clone(),
        dns_setup: dns_setup.clone(),
        monitor: monitor.clone(),
        recovery,
        backups: BackupsDesk::new(Arc::clone(&store)),
        hostname: site.mail_host.clone(),
        webmail: Some(Webmail::new(WebmailParts {
            store: Arc::clone(&store),
            keys: Arc::clone(&keys),
            sign_in,
            mailboxes,
            submission,
            changes,
            hostname: site.mail_host.clone(),
            stopping,
        })),
        site_setup: Some(SiteSetup::new(SiteSetupParts {
            store: Arc::clone(&store),
            keys: Arc::clone(&keys),
            dns: dns_setup.clone(),
            relay: relay_for_setup,
            tls: Arc::clone(&tls),
            data_directory: config.data_directory.clone(),
            https: HttpsClient::new(&roots, HttpsLimits::default()),
            address: Arc::new(GoogleMetadata::new(&roots)),
            restart,
        })),
    };
    let routes = router(
        if settings.finished {
            // Dashboard at admin.mail.<domain>; mail.<domain> belongs to the webmail (R9 10.3).
            Boundary::named(&site.admin_host, &site.mail_host, BoundaryLimits::default())
        } else {
            // Until setup is finished the dashboard also answers on the IP address.
            Boundary::any_host(BoundaryLimits::default())
        },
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
        store,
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
    hostname: &str,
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
        (hostname, trusted_roots()?),
    );
    Ok(Some(QueueWorker::new(Sending {
        store: Arc::clone(store),
        relay: Arc::new(relay),
        hostname: hostname.to_owned(),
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

fn unix_now() -> Result<i64, Box<dyn Error>> {
    let elapsed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(i64::try_from(elapsed.as_secs())?)
}
