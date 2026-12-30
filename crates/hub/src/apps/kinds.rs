//! What the files of an app are: the type each is served as, and what must not be among them. The type
//! is ours to say: a browser runs no script and no WebAssembly that comes without the right one, and a
//! host that stores the wrong one keeps it (the sorting visualizer, Dec 29).

use crate::threads::redact::redact_text;

/// The type of `path`, by its ending.
pub fn type_of(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
    match ending.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "pdf" => "application/pdf",
        "xml" => "application/xml",
        "txt" | "md" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Whether a file of this name is a key or a sign-in, whatever is in it.
fn secret_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    [".pem", ".key", ".p12", ".pfx", ".p8", ".jks", ".keystore"]
        .iter()
        .any(|ending| name.ends_with(ending))
        || ["id_rsa", "id_ed25519", "id_ecdsa", "credentials.json"].contains(&name.as_str())
}

/// Why this file can't be in an app that people open: it is a key, or one is written in it.
pub fn holds_secret(path: &str, bytes: &[u8]) -> Option<&'static str> {
    if secret_name(path) {
        return Some("is a key or a sign-in by its name");
    }
    let text = std::str::from_utf8(bytes).ok()?;
    matches!(redact_text(text), std::borrow::Cow::Owned(_))
        .then_some("has a key or a token written in it")
}
