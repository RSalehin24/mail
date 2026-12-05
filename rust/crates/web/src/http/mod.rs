//! The dashboard's HTTP server: request guard, JSON errors, API routes and the web UI.

mod assets;
mod auth_routes;
mod backup_routes;
mod boundary;
mod domain_routes;
mod error;
mod forwarding_routes;
mod mailbox_routes;
mod monitor_routes;
mod recovery_routes;
mod relay_routes;
mod router;
mod server;
mod setup_routes;
mod site_setup_routes;
mod state;
mod webmail_events;
mod webmail_routes;

pub use assets::Assets;
pub use boundary::{BODY_LIMIT, Boundary, BoundaryLimits};
pub use error::{ApiError, RequestId};
pub use router::router;
pub use server::{ClientAddress, HttpsServer, HttpsSettings, serve_connection};
pub use setup_routes::{SetupMode, setup_router};
pub use state::Dashboard;
pub(crate) use state::now;
