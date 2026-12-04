//! The web UI embedded at build time (`build.rs`, 01-FRONTEND section 7.1).

use std::sync::Arc;

use mailadmin_web::http::Assets;

include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

/// The embedded UI, served without copying it.
pub fn assets() -> Arc<Assets> {
    Assets::new(
        UI_ASSETS
            .iter()
            .map(|(path, body)| ((*path).to_owned(), *body)),
    )
}

/// `--print-assets`: one line per file, `SHA-256  size  path`, for release evidence; an error
/// when no UI is embedded.
pub fn print_assets() -> Result<String, Box<dyn std::error::Error>> {
    let listing = assets().listing();
    if listing.is_empty() {
        return Err("no web UI is embedded in this binary".into());
    }
    Ok(listing
        .iter()
        .map(|(path, size, hash)| format!("{hash}  {size}  {path}"))
        .collect::<Vec<_>>()
        .join("\n"))
}
