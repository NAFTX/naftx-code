//! The mobile web client, compiled into the binary.

use axum::body::Body;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "pwa/"]
struct Assets;

/// Everything is same-origin; the page cannot contact third parties.
const POLICY: &str = "default-src 'self'; connect-src 'self'; object-src 'none'; \
                      base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

fn content_type(path: &str) -> String {
    if path.ends_with(".webmanifest") {
        return "application/manifest+json".to_owned();
    }
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string()
}

/// Serves an asset, or the app shell for any other path.
pub(super) async fn serve(method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let requested = uri.path().trim_start_matches('/');
    let found = Assets::get(requested)
        .map(|file| (requested, file))
        .or_else(|| Assets::get("index.html").map(|file| ("index.html", file)));
    let Some((path, file)) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (CONTENT_TYPE, content_type(path)),
            (CONTENT_SECURITY_POLICY, POLICY.to_owned()),
            (X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (REFERRER_POLICY, "no-referrer".to_owned()),
            (CACHE_CONTROL, "no-cache".to_owned()),
        ],
        Body::from(file.data.into_owned()),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(path: &str) -> String {
        let file = Assets::get(path).unwrap_or_else(|| panic!("{path} is not embedded"));
        String::from_utf8(file.data.into_owned()).unwrap()
    }

    #[test]
    fn embeds_every_file_the_shell_references() {
        let index = text("index.html");
        for path in ["app.css", "app.js", "manifest.webmanifest", "icon.svg"] {
            assert!(index.contains(path), "index.html does not reference {path}");
            assert!(Assets::get(path).is_some(), "{path} is not embedded");
        }
    }

    #[test]
    fn uses_the_naftx_night_palette() {
        let css = text("app.css");
        for color in ["#08080a", "#111116", "#1f1f28", "#ec4899", "#f472b6"] {
            assert!(css.contains(color), "missing {color}");
        }
    }

    #[test]
    fn loads_nothing_from_other_origins() {
        for path in Assets::iter() {
            let body = text(&path).replace("http://www.w3.org/2000/svg", "");
            assert!(
                !body.contains("http://") && !body.contains("https://"),
                "{path} references an external URL"
            );
        }
    }
}
