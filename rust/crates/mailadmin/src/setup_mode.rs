//! Setup mode (R9 10.2, 11-PRODUCT section 3a): a server with no site yet serves only the
//! setup form on its dashboard port, by any host (its IP address), with a self-signed
//! certificate made at start. The mail ports stay closed. Once the form is saved the process
//! ends with `RESTART_STATUS`, and systemd starts it again in normal mode.

use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex};

use mailadmin_net::{TlsSource, self_signed};
use mailadmin_store::Store;
use mailadmin_web::SecretKeys;
use mailadmin_web::http::{
    Boundary, BoundaryLimits, HttpsServer, HttpsSettings, SetupMode, setup_router,
};
use tokio::sync::watch;

use crate::certificates;
use crate::config::Config;

/// The exit status that asks systemd for a restart into normal mode.
pub const RESTART_STATUS: u8 = 75;
/// The name in the throwaway certificate; browsers warn about it either way.
const CERTIFICATE_NAME: &str = "mailadmin-setup";
/// Where the certificate's fingerprint is written, for the install command to show.
const FINGERPRINT_FILE: &str = "setup-fingerprint";

/// The site was saved: the server must start again in normal mode.
#[derive(Debug)]
pub struct RestartRequested;

impl fmt::Display for RestartRequested {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the site is saved; restarting in normal mode")
    }
}

impl Error for RestartRequested {}

/// The certificate the server already has (`[tls]`, else one kept in the data directory), or
/// a throwaway self-signed one; with what the owner compares (a fingerprint, or "provided").
fn certificate(config: &Config) -> Result<(Arc<TlsSource>, String), Box<dyn Error>> {
    if let Some(tls) = &config.tls {
        let source = crate::serve::load_tls(tls)?;
        certificates::adopt_saved(&config.data_directory, &source);
        return Ok((source, "the [tls] certificate".to_owned()));
    }
    let (source, fingerprint) = self_signed(CERTIFICATE_NAME)?;
    let source = Arc::new(source);
    certificates::adopt_saved(&config.data_directory, &source);
    Ok((source, fingerprint))
}

/// Serves the setup form until it is saved (then `RestartRequested`) or `shutdown` completes.
pub async fn serve_setup(
    config: &Config,
    (store, keys): (Store, Arc<SecretKeys>),
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let address = config
        .web_listen
        .ok_or("this server is not set up and has no [web] listen to set it up on")?;
    let (tls, fingerprint) = certificate(config)?;
    mailadmin_net::write_private(
        &config.data_directory.join(FINGERPRINT_FILE),
        format!("{fingerprint}\n").as_bytes(),
    )?;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}"))?;
    tracing::info!(component = "setup", address = %listener.local_addr()?, %fingerprint,
        "not set up yet: open https://<this server's address> and use the one-time code");
    let (saved, mut on_saved) = watch::channel(false);
    let mode = SetupMode {
        store: Arc::new(Mutex::new(store)),
        keys,
        assets: crate::ui::assets(),
        saved,
    };
    let router = setup_router(Boundary::any_host(BoundaryLimits::default()), mode);
    let server = HttpsServer::new(HttpsSettings::default(), router, tls);
    server
        .serve(listener, async {
            tokio::select! {
                () = shutdown => {}
                _ = on_saved.wait_for(|saved| *saved) => {}
            }
        })
        .await;
    if *on_saved.borrow() {
        return Err(Box::new(RestartRequested));
    }
    Ok(())
}
