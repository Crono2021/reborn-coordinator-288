//! Admin SPA (apps/admin), embedded at compile time from `apps/admin/dist`.
//! Build it first with `pnpm build:admin`; without it a placeholder page is
//! served (the API keeps working).
//!
//! With `REBORN_ADMIN_DIR`, a panel in that folder is served instead, so it can
//! change without rebuilding or restarting. Its file `version` must hold the
//! version of the program: after an update the old folder is ignored.

use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

#[derive(rust_embed::Embed)]
#[folder = "../../apps/admin/dist"]
#[allow_missing = true]
struct Assets;

/// The folder of `REBORN_ADMIN_DIR`, if set.
fn folder() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os("REBORN_ADMIN_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
    })
    .as_deref()
}

/// A file of the panel in `dir`, if that panel is for this version.
fn read(dir: &Path, path: &str) -> Option<Vec<u8>> {
    let version = std::fs::read_to_string(dir.join("version")).ok()?;
    let inside = Path::new(path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    if version.trim() != env!("CARGO_PKG_VERSION") || !inside {
        return None;
    }
    std::fs::read(dir.join(path)).ok()
}

const PLACEHOLDER: &str = r#"<!doctype html><html lang="es"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>reborn coordinator</title></head>
<body style="font-family:system-ui;max-width:40rem;margin:2rem auto;padding:0 1rem">
<h1>reborn coordinator</h1><p>El panel no está compilado (<code>pnpm build:admin</code>). La API está en <code>/api/v1/</code>.</p>
</body></html>"#;

fn file(path: &str) -> Option<Response> {
    // Pages opened before a change may still ask for the built-in files.
    let data = match folder().and_then(|d| read(d, path)) {
        Some(data) => data.into(),
        None => Assets::get(path)?.data,
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    Some(
        (
            [
                (header::CONTENT_TYPE, mime.as_ref().to_string()),
                (header::CACHE_CONTROL, cache.to_string()),
            ],
            data,
        )
            .into_response(),
    )
}

pub fn index() -> Response {
    file("index.html").unwrap_or_else(|| {
        (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            PLACEHOLDER,
        )
            .into_response()
    })
}

/// Static assets; unknown paths fall back to the SPA entry point.
pub async fn static_or_index(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !path.is_empty()
        && !path.contains("..")
        && let Some(r) = file(path)
    {
        return r;
    }
    index()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_folder_only_serves_its_own_version() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("panel");
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(tmp.path().join("secret"), "x").unwrap();
        std::fs::write(dir.join("index.html"), "new").unwrap();
        std::fs::write(dir.join("assets/a.js"), "js").unwrap();
        assert!(read(&dir, "index.html").is_none(), "no version yet");
        std::fs::write(dir.join("version"), "0.0.1\n").unwrap();
        assert!(read(&dir, "index.html").is_none(), "of another version");
        std::fs::write(dir.join("version"), env!("CARGO_PKG_VERSION")).unwrap();
        assert_eq!(read(&dir, "index.html").unwrap(), b"new");
        assert_eq!(read(&dir, "assets/a.js").unwrap(), b"js");
        assert!(read(&dir, "../secret").is_none());
        assert!(read(&dir, tmp.path().join("secret").to_str().unwrap()).is_none());
        assert!(read(&dir, "assets").is_none());
    }
}
