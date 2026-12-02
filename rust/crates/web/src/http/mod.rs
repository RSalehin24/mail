//! The dashboard's HTTP server: request guard, JSON errors, API routes and the web UI.

mod assets;
mod boundary;
mod error;
mod router;
mod server;

pub use assets::Assets;
pub use boundary::{BODY_LIMIT, Boundary, BoundaryLimits};
pub use error::{ApiError, RequestId};
pub use router::router;
pub use server::{ClientAddress, HttpsServer, HttpsSettings, serve_connection};
