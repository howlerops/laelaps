//! Serves a folder the way the app Worker serves an app in its frame: the same policy, the same
//! headers, the same changes to a page, and a page that has no origin. So a test can see that what a tool
//! builds runs in a preview, without Laelaps (`scripts/preview-nsh.sh`).
//!
//! The app's own server (`/api/`) is not run here: it answers with the path and the query it was asked.
//!
//! `cargo run -p app-worker --example preview -- FOLDER`: prints the app's address and serves until it is
//! stopped, to this computer alone.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path};

const FRAME: &str = "0123456789abcdef0123456789abcdef";

/// Like `hub::apps::kinds`, for what a build writes.
fn kind(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn answer(folder: &Path, host: &str, mut to: TcpStream) -> std::io::Result<()> {
    let mut lines = BufReader::new(to.try_clone()?).lines();
    let first = lines.next().transpose()?.unwrap_or_default();
    while lines
        .next()
        .transpose()?
        .is_some_and(|line| !line.is_empty())
    {}
    let whole = first.split(' ').nth(1).unwrap_or_default();
    let path = whole.split('?').next().unwrap_or_default();
    let file = match app_worker::asked(path) {
        Some(app_worker::Asked::File(FRAME, "")) => Some("index.html"),
        Some(app_worker::Asked::File(FRAME, file)) => Some(file),
        _ => None,
    };
    let inside = |file: &&str| {
        let parts = Path::new(file).components();
        parts
            .into_iter()
            .all(|part| matches!(part, Component::Normal(_)))
    };
    let found = file.filter(inside).and_then(|file| {
        let bytes = std::fs::read(folder.join(file)).ok()?;
        Some((kind(file), bytes))
    });
    let asked = whole
        .strip_prefix(&format!("/f/{FRAME}/"))
        .filter(|asked| app_worker::server::is_server(asked.split('?').next().unwrap_or_default()));
    let found = asked
        .map(|asked| ("text/plain; charset=utf-8", asked.as_bytes().to_vec()))
        .or(found);
    let (status, kind, body) = match found {
        Some((kind, bytes)) if kind.starts_with("text/html") => {
            let page = app_worker::page(&String::from_utf8_lossy(&bytes), FRAME);
            ("200 OK", kind, page.into_bytes())
        }
        Some((kind, bytes)) => ("200 OK", kind, bytes),
        None => {
            eprintln!("not there: {path}");
            ("404 Not Found", "text/plain", b"no such file".to_vec())
        }
    };
    write!(to, "HTTP/1.1 {status}\r\nconnection: close\r\n")?;
    write!(
        to,
        "content-type: {kind}\r\ncontent-length: {}\r\n",
        body.len()
    )?;
    write!(
        to,
        "content-security-policy: {}\r\n",
        app_worker::inside(host)
    )?;
    for (name, value) in app_worker::HEADERS {
        write!(to, "{name}: {value}\r\n")?;
    }
    write!(to, "access-control-allow-origin: *\r\n")?;
    write!(to, "cross-origin-resource-policy: cross-origin\r\n\r\n")?;
    to.write_all(&body)
}

fn main() -> std::io::Result<()> {
    let folder = std::env::args().nth(1).expect("the folder of a built app");
    let folder = std::fs::canonicalize(folder)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let host = format!("http://{}", listener.local_addr()?);
    println!("{host}/f/{FRAME}/");
    for stream in listener.incoming().flatten() {
        let (folder, host) = (folder.clone(), host.clone());
        std::thread::spawn(move || {
            if let Err(error) = answer(&folder, &host, stream) {
                eprintln!("{error}");
            }
        });
    }
    Ok(())
}
