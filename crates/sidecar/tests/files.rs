//! Tests for user file parts → ACP prompt blocks (`bridge::files`, PLAN-v2 §4.1).
//!
//! Downloads go to a local plain-HTTP server (a raw TCP listener, so the chunked and redirect
//! cases are exact). Those tests use `FilePolicy::loopback_for_tests`, the explicit
//! test-only allowance; the production default never sets it, and a test checks that default.
//! The SSRF tests run under the production default, or inject a resolver.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use protocol::tunnel::ContentPart;
use sidecar::acp::fs::Workspace;
use sidecar::bridge::files::{
    AttachmentError, DEFAULT_MAX_BYTES, FilePolicy, has_image_magic, is_public, prompt_blocks,
    sanitize_name, sha256_hex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-image-bytes";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0fake-jpeg-bytes";
const GIF: &[u8] = b"GIF89afake-gif-bytes";
const WEBP: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 fake-webp";
const NOTES: &str = "hello attachments";
const PLAN: &[u8] = include_bytes!("fixtures/pdf/words.pdf");

// ---- a local HTTP server -----------------------------------------------------------------------

struct Reply {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    /// Sent with `Transfer-Encoding: chunked` and no `Content-Length`.
    chunked: bool,
    location: Option<&'static str>,
}

fn ok(content_type: &'static str, body: impl Into<Vec<u8>>) -> Reply {
    Reply {
        status: 200,
        reason: "OK",
        content_type,
        body: body.into(),
        chunked: false,
        location: None,
    }
}

fn reply_for(path: &str) -> Reply {
    match path {
        "/image.png" => ok("image/png", PNG),
        "/notes.txt" => ok("text/plain", NOTES),
        "/plan.pdf" => ok("application/pdf", PLAN),
        "/image.jpg" => ok("image/jpeg", JPEG),
        "/image.gif" => ok("image/gif", GIF),
        "/image.webp" => ok("image/webp", WEBP),
        // Declared as an image, but the bytes are something else.
        "/png-as-jpeg.jpg" => ok("image/jpeg", PNG),
        "/text-as-png.png" => ok("image/png", NOTES),
        "/gif-as-png.png" => ok("image/png", GIF),
        "/wav-as-webp.webp" => ok("image/webp", b"RIFF\x24\x00\x00\x00WAVEfmt "),
        "/big" => ok("application/octet-stream", vec![7u8; 100]),
        "/big-chunked" => Reply {
            chunked: true,
            ..ok("application/octet-stream", vec![7u8; 100])
        },
        "/redirect" => Reply {
            status: 302,
            reason: "Found",
            location: Some("/notes.txt"),
            ..ok("text/plain", Vec::new())
        },
        // The hub's own attachment links, as a cloud workspace fetches them (Dec 27).
        _ if path.starts_with("/v1/attachments/org_1/att_png?exp=1&sig=") => ok("image/png", PNG),
        _ if path.starts_with("/v1/attachments/org_1/att_txt?exp=1&sig=") => {
            ok("text/plain", NOTES)
        }
        _ => Reply {
            status: 404,
            reason: "Not Found",
            ..ok("text/plain", "nope")
        },
    }
}

fn wire(reply: &Reply) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\n",
        reply.status, reply.reason, reply.content_type
    )
    .into_bytes();
    if let Some(location) = reply.location {
        out.extend(format!("Location: {location}\r\n").bytes());
    }
    if reply.chunked {
        out.extend(b"Transfer-Encoding: chunked\r\n\r\n");
        for chunk in reply.body.chunks(10) {
            out.extend(format!("{:x}\r\n", chunk.len()).bytes());
            out.extend(chunk);
            out.extend(b"\r\n");
        }
        out.extend(b"0\r\n\r\n");
    } else {
        out.extend(format!("Content-Length: {}\r\n\r\n", reply.body.len()).bytes());
        out.extend(&reply.body);
    }
    out
}

/// Starts the test server on 127.0.0.1 with an ephemeral port and returns its address.
async fn serve() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request).into_owned();
                let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let _ = socket.write_all(&wire(&reply_for(&path))).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    addr
}

// ---- helpers -----------------------------------------------------------------------------------

fn file(name: &str, mime_type: &str, url: String) -> ContentPart {
    ContentPart::File {
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        url,
        size: None,
        sha256: None,
    }
}

/// The policy the local test server needs: plain http and loopback allowed.
fn test_policy() -> FilePolicy {
    FilePolicy::loopback_for_tests(DEFAULT_MAX_BYTES)
}

/// [`test_policy`] with another size cap.
fn test_policy_capped(max_bytes: u64) -> FilePolicy {
    FilePolicy::loopback_for_tests(max_bytes)
}

fn workspace() -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().expect("tempdir");
    let workspace = Workspace::new(dir.path()).expect("workspace");
    (dir, workspace)
}

fn attachments_dir(root: &Path) -> std::path::PathBuf {
    root.join(".sm").join("attachments")
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("ip literal")
}

fn is_attachment_error(error: &AttachmentError) -> bool {
    error.code() == "attachment"
}

// ---- the criteria ------------------------------------------------------------------------------

#[tokio::test]
async fn image_file_becomes_an_image_block() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let parts = [file(
        "pic.png",
        "image/png",
        format!("http://{addr}/image.png"),
    )];
    let blocks = prompt_blocks(&parts, &ws, &test_policy())
        .await
        .expect("image");
    assert_eq!(blocks.len(), 1);
    let value = serde_json::to_value(&blocks[0]).expect("json");
    assert_eq!(value["type"], "image");
    assert_eq!(value["mimeType"], "image/png");
    assert_eq!(value["data"], STANDARD.encode(PNG));
    // Images are not written to the workspace.
    assert!(!attachments_dir(dir.path()).exists());
}

#[tokio::test]
async fn each_image_type_with_matching_bytes_becomes_an_image_block() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    for (name, mime, path, bytes) in [
        ("pic.png", "image/png", "/image.png", PNG),
        ("pic.jpg", "image/jpeg", "/image.jpg", JPEG),
        ("pic.gif", "image/gif", "/image.gif", GIF),
        ("pic.webp", "image/webp", "/image.webp", WEBP),
    ] {
        let parts = [file(name, mime, format!("http://{addr}{path}"))];
        let blocks = prompt_blocks(&parts, &ws, &test_policy())
            .await
            .unwrap_or_else(|error| panic!("{mime}: {error}"));
        let value = serde_json::to_value(&blocks[0]).expect("json");
        assert_eq!(value["type"], "image", "{mime}");
        assert_eq!(value["mimeType"], mime);
        assert_eq!(value["data"], STANDARD.encode(bytes), "{mime}");
    }
    assert!(!attachments_dir(dir.path()).exists());
}

#[tokio::test]
async fn a_photo_called_another_type_goes_as_what_it_is() {
    let addr = serve().await;
    let (_dir, ws) = workspace();
    for (mime, path, is) in [
        ("image/png", "/gif-as-png.png", "image/gif"),
        ("image/jpeg", "/png-as-jpeg.jpg", "image/png"),
    ] {
        let parts = [file("a", mime, format!("http://{addr}{path}"))];
        let blocks = prompt_blocks(&parts, &ws, &test_policy())
            .await
            .expect(path);
        let value = serde_json::to_value(&blocks[0]).expect("json");
        assert_eq!(value["mimeType"], is, "{path}");
    }
}

#[tokio::test]
async fn an_image_that_is_none_fails_with_the_attachment_code() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    // Text declared as PNG, a RIFF/WAVE file declared as WebP.
    for (name, mime, path) in [
        ("a.png", "image/png", "/text-as-png.png"),
        ("a.webp", "image/webp", "/wav-as-webp.webp"),
    ] {
        let parts = [file(name, mime, format!("http://{addr}{path}"))];
        let error = prompt_blocks(&parts, &ws, &test_policy())
            .await
            .expect_err(path);
        assert!(
            matches!(error, AttachmentError::ImageMismatch { .. }),
            "{path}: {error}"
        );
        assert_eq!(error.code(), "attachment");
        assert!(!error.to_string().contains(&addr.to_string()));
    }
    assert!(!attachments_dir(dir.path()).exists());
}

#[test]
fn image_magic_is_checked_per_type() {
    assert!(has_image_magic("image/png", PNG));
    assert!(has_image_magic("image/jpeg", JPEG));
    assert!(has_image_magic("image/gif", GIF));
    assert!(has_image_magic("image/gif", b"GIF87a"));
    assert!(has_image_magic("image/webp", WEBP));
    // A type's magic is not accepted for another type, and short input is refused.
    assert!(!has_image_magic("image/png", JPEG));
    assert!(!has_image_magic("image/jpeg", PNG));
    assert!(!has_image_magic("image/gif", PNG));
    assert!(!has_image_magic("image/webp", b"RIFF"));
    assert!(!has_image_magic("image/webp", b"RIFF\x00\x00\x00\x00WAVE"));
    assert!(!has_image_magic("image/png", b""));
}

#[tokio::test]
async fn text_file_is_stored_under_sm_attachments_and_referenced() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let parts = [
        ContentPart::Text {
            text: "read this".to_owned(),
        },
        file(
            "notes.txt",
            "text/plain",
            format!("http://{addr}/notes.txt"),
        ),
    ];
    let blocks = prompt_blocks(&parts, &ws, &test_policy())
        .await
        .expect("text file");
    assert_eq!(blocks.len(), 2);
    let text = serde_json::to_value(&blocks[0]).expect("json");
    assert_eq!(text["type"], "text");
    assert_eq!(text["text"], "read this");
    let reference = serde_json::to_value(&blocks[1]).expect("json");
    assert_eq!(reference["type"], "text");
    assert_eq!(reference["text"], "@.sm/attachments/notes.txt");
    let stored = std::fs::read_to_string(attachments_dir(dir.path()).join("notes.txt"))
        .expect("stored file");
    assert_eq!(stored, NOTES);
    // `.sm/` is ignored by git before the file is there, so it is never committed or pushed.
    let ignore = std::fs::read_to_string(dir.path().join(".sm/.gitignore")).expect("gitignore");
    assert_eq!(ignore, sidecar::bridge::files::SM_GITIGNORE);
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", &dir.path().display().to_string()])
            .args(args)
            .output()
            .expect("git")
    };
    assert!(git(&["init", "-q"]).status.success());
    assert!(git(&["add", "-A"]).status.success());
    let staged = git(&["status", "--porcelain"]);
    assert!(
        String::from_utf8_lossy(&staged.stdout).trim().is_empty(),
        "{}",
        String::from_utf8_lossy(&staged.stdout)
    );
}

#[tokio::test]
async fn a_pdf_gets_its_words_beside_it_and_the_prompt_says_where() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let parts = [file(
        "The plan.pdf",
        "application/pdf",
        format!("http://{addr}/plan.pdf"),
    )];
    // Given twice, the second pair of files gets names of its own.
    for (pdf, words) in [
        ("The_plan.pdf", "The_plan.pdf.txt"),
        ("The_plan-2.pdf", "The_plan-2.pdf.txt"),
    ] {
        let blocks = prompt_blocks(&parts, &ws, &test_policy())
            .await
            .expect("pdf");
        let value = serde_json::to_value(&blocks[0]).expect("json");
        let text = value["text"].as_str().expect("text");
        assert!(text.starts_with(&format!("@.sm/attachments/{pdf}\n")));
        let place = format!("(4 pages), are in @.sm/attachments/{words}.");
        assert!(text.contains(&place), "{text}");
        let stored = attachments_dir(dir.path());
        assert_eq!(std::fs::read(stored.join(pdf)).expect("the file"), PLAN);
        let words = std::fs::read_to_string(stored.join(words)).expect("its words");
        assert!(words.contains("Pick the apples before the frost."));
    }
}

#[tokio::test]
async fn size_cap_is_enforced_by_content_length() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let policy = test_policy_capped(50);
    let parts = [file(
        "big.bin",
        "application/octet-stream",
        format!("http://{addr}/big"),
    )];
    let error = prompt_blocks(&parts, &ws, &policy)
        .await
        .expect_err("over the cap");
    assert!(matches!(error, AttachmentError::TooLarge { max: 50, .. }));
    assert!(is_attachment_error(&error));
    assert!(!attachments_dir(dir.path()).join("big.bin").exists());
}

#[tokio::test]
async fn size_cap_is_enforced_while_streaming_without_content_length() {
    let addr = serve().await;
    let (_dir, ws) = workspace();
    let url = format!("http://{addr}/big-chunked");

    let over = test_policy_capped(50);
    let error = prompt_blocks(
        &[file("big.bin", "application/octet-stream", url.clone())],
        &ws,
        &over,
    )
    .await
    .expect_err("streamed past the cap");
    assert!(matches!(error, AttachmentError::TooLarge { .. }));

    // Exactly the cap is accepted.
    let exact = test_policy_capped(100);
    prompt_blocks(
        &[file("big.bin", "application/octet-stream", url)],
        &ws,
        &exact,
    )
    .await
    .expect("body at the cap");
}

#[tokio::test]
async fn declared_size_over_the_cap_is_refused_before_any_download() {
    let (_dir, ws) = workspace();
    // Nothing listens on this port: the size check must answer before any connection.
    let part = ContentPart::File {
        name: "huge.bin".to_owned(),
        mime_type: "application/octet-stream".to_owned(),
        url: "https://127.0.0.1:1/huge".to_owned(),
        size: Some(DEFAULT_MAX_BYTES + 1),
        sha256: None,
    };
    let error = prompt_blocks(&[part], &ws, &FilePolicy::default())
        .await
        .expect_err("declared over the cap");
    assert!(matches!(error, AttachmentError::TooLarge { .. }));
}

#[tokio::test]
async fn sha256_is_checked_when_given() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let url = format!("http://{addr}/notes.txt");
    let digest = sha256_hex(NOTES.as_bytes());

    let good = ContentPart::File {
        name: "notes.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        url: url.clone(),
        size: None,
        sha256: Some(digest.to_uppercase()),
    };
    prompt_blocks(&[good], &ws, &test_policy())
        .await
        .expect("digest matches (case-insensitive)");

    let bad = ContentPart::File {
        name: "other.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        url,
        size: None,
        sha256: Some("00".repeat(32)),
    };
    let error = prompt_blocks(&[bad], &ws, &test_policy())
        .await
        .expect_err("digest mismatch");
    assert!(matches!(error, AttachmentError::Sha256Mismatch { .. }));
    assert!(is_attachment_error(&error));
    assert!(!attachments_dir(dir.path()).join("other.txt").exists());
}

#[tokio::test]
async fn non_https_urls_are_rejected_under_the_production_default() {
    let (_dir, ws) = workspace();
    for url in [
        "http://example.com/a.txt",
        "file:///etc/passwd",
        "data:text/plain,hello",
        "ftp://example.com/a.txt",
    ] {
        let parts = [file("a.txt", "text/plain", url.to_owned())];
        let error = prompt_blocks(&parts, &ws, &FilePolicy::default())
            .await
            .expect_err(url);
        assert!(
            matches!(error, AttachmentError::NotHttps { .. }),
            "{url}: {error}"
        );
        assert_eq!(error.code(), "attachment");
    }
}

#[tokio::test]
async fn private_and_loopback_addresses_are_rejected() {
    let (_dir, ws) = workspace();
    let production = FilePolicy::default();

    // IP literals: loopback, unique-local, metadata link-local, unspecified.
    for url in [
        "https://127.0.0.1:1/x",
        "https://[::1]/x",
        "https://169.254.169.254/latest",
        "https://10.0.0.5/x",
        "https://0.0.0.0/x",
    ] {
        let error = prompt_blocks(&[file("x", "text/plain", url.to_owned())], &ws, &production)
            .await
            .expect_err(url);
        assert!(
            matches!(error, AttachmentError::NonPublicAddress { .. }),
            "{url}: {error}"
        );
    }

    // The test allowance covers loopback only, not private ranges.
    let error = prompt_blocks(
        &[file("x", "text/plain", "http://10.0.0.5/x".to_owned())],
        &ws,
        &test_policy(),
    )
    .await
    .expect_err("private under the test flag");
    assert!(matches!(error, AttachmentError::NonPublicAddress { .. }));

    // A name whose resolved addresses include a private one is refused, pinned or not.
    let resolver: sidecar::bridge::files::Resolver =
        Arc::new(|host: &str, _port: u16| -> std::io::Result<Vec<IpAddr>> {
            Ok(match host {
                "files.example.test" => vec![ip("10.1.2.3")],
                "mixed.example.test" => vec![ip("93.184.216.34"), ip("192.168.0.1")],
                _ => Vec::new(),
            })
        });
    let mut policy = FilePolicy::default();
    policy.resolver = Some(resolver);
    for host in ["files.example.test", "mixed.example.test"] {
        let url = format!("https://{host}/x");
        let error = prompt_blocks(&[file("x", "text/plain", url)], &ws, &policy)
            .await
            .expect_err(host);
        assert!(
            matches!(error, AttachmentError::NonPublicAddress { .. }),
            "{host}: {error}"
        );
    }
}

#[test]
fn address_classification_covers_the_non_public_ranges() {
    for ip in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "198.18.0.1",
        "192.0.2.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fc00::1",
        "fd12::1",
        "fe80::1",
        "ff02::1",
        "2001:db8::1",
        "::ffff:10.0.0.1",
        "64:ff9b::a00:1",
    ] {
        assert!(
            !is_public(ip.parse().expect("ip")),
            "{ip} must not be public"
        );
    }
    for ip in ["93.184.216.34", "8.8.8.8", "172.32.0.1", "2606:4700::1111"] {
        assert!(is_public(ip.parse().expect("ip")), "{ip} must be public");
    }
}

#[tokio::test]
async fn filename_traversal_is_sanitized() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    // A probe name no other test uses, to show nothing was written beside the workspace.
    let probe = format!("traversal-probe-{}.txt", std::process::id());
    let escape = dir.path().parent().expect("parent").join(&probe);
    let url = format!("http://{addr}/notes.txt");

    let names = [
        (
            format!("../../{probe}"),
            "@.sm/attachments/".to_owned() + &probe,
        ),
        (
            "/etc/passwd".to_owned(),
            "@.sm/attachments/passwd".to_owned(),
        ),
        (
            "..\\..\\win.txt".to_owned(),
            "@.sm/attachments/win.txt".to_owned(),
        ),
        (".hidden".to_owned(), "@.sm/attachments/hidden".to_owned()),
        ("..".to_owned(), "@.sm/attachments/attachment".to_owned()),
        (
            "a b?c.txt".to_owned(),
            "@.sm/attachments/a_b_c.txt".to_owned(),
        ),
    ];
    for (name, expected) in names {
        let parts = [file(&name, "text/plain", url.clone())];
        let blocks = prompt_blocks(&parts, &ws, &test_policy())
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let value = serde_json::to_value(&blocks[0]).expect("json");
        assert_eq!(value["text"], expected, "name {name:?}");
    }

    assert!(
        !escape.exists(),
        "a traversal name wrote outside the workspace"
    );
    assert!(attachments_dir(dir.path()).join(&probe).exists());
    assert_eq!(sanitize_name("../../x/y.png"), "y.png");
    assert_eq!(sanitize_name("notes.tar.gz"), "notes.tar.gz");
    assert_eq!(sanitize_name(""), "attachment");
}

#[tokio::test]
async fn duplicate_names_get_a_suffix_and_keep_both_files() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let url = format!("http://{addr}/notes.txt");
    let parts = [
        file("notes.txt", "text/plain", url.clone()),
        file("notes.txt", "text/plain", url),
    ];
    let blocks = prompt_blocks(&parts, &ws, &test_policy())
        .await
        .expect("both files");
    let first = serde_json::to_value(&blocks[0]).expect("json");
    let second = serde_json::to_value(&blocks[1]).expect("json");
    assert_eq!(first["text"], "@.sm/attachments/notes.txt");
    assert_eq!(second["text"], "@.sm/attachments/notes-2.txt");
    let dir = attachments_dir(dir.path());
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).expect("first"),
        NOTES
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("notes-2.txt")).expect("second"),
        NOTES
    );
}

#[tokio::test]
async fn failed_downloads_fail_with_the_attachment_code() {
    let addr = serve().await;
    let (_dir, ws) = workspace();
    // A 404 and a redirect (redirects are not followed) both fail the attachment.
    for path in ["/missing", "/redirect"] {
        let url = format!("http://{addr}{path}");
        let error = prompt_blocks(&[file("x.txt", "text/plain", url)], &ws, &test_policy())
            .await
            .expect_err(path);
        assert!(
            matches!(error, AttachmentError::Status { .. }),
            "{path}: {error}"
        );
        assert_eq!(error.code(), "attachment");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_attachments_directory_that_links_outside_the_workspace_is_refused() {
    let addr = serve().await;
    let (dir, ws) = workspace();
    let outside = tempfile::tempdir().expect("outside");
    std::os::unix::fs::symlink(outside.path(), dir.path().join(".sm")).expect("symlink");
    let url = format!("http://{addr}/notes.txt");
    let error = prompt_blocks(&[file("notes.txt", "text/plain", url)], &ws, &test_policy())
        .await
        .expect_err("symlinked attachments dir");
    assert!(matches!(error, AttachmentError::Store { .. }));
    assert!(!outside.path().join("attachments").exists());
    assert!(
        std::fs::read_dir(outside.path())
            .expect("list")
            .next()
            .is_none()
    );
}

#[test]
fn production_default_never_allows_the_test_flag() {
    let policy = FilePolicy::default();
    assert!(!policy.allows_loopback());
    assert_eq!(policy.max_bytes, 20 * 1024 * 1024);
}

// ---- the edge's CA (M1A-017a) ------------------------------------------------------------------

/// An HTTPS server on 127.0.0.1 whose certificate is signed by a CA made here (as the outbound
/// handler's, which terminates a cloud workspace's HTTPS). Returns its address and the CA's PEM.
async fn serve_tls() -> (SocketAddr, String) {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    use tokio_rustls::rustls;
    use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

    let ca_key = KeyPair::generate().expect("ca key");
    let mut ca_params = CertificateParams::new(Vec::new()).expect("ca params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).expect("ca");
    let leaf_key = KeyPair::generate().expect("leaf key");
    let leaf = CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .expect("leaf params")
        .signed_by(&leaf_key, &ca, &ca_key)
        .expect("leaf");
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_no_client_auth()
    .with_single_cert(vec![leaf.der().clone()], key)
    .expect("server config");
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                // A client that does not trust the CA ends the handshake here.
                let Ok(mut socket) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request).into_owned();
                let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let _ = socket.write_all(&wire(&reply_for(&path))).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (addr, ca.pem())
}

#[tokio::test]
async fn the_download_trusts_the_ca_in_the_policy_as_behind_the_outbound_handler() {
    let (addr, ca_pem) = serve_tls().await;
    let ca_dir = tempfile::tempdir().expect("tempdir");
    let ca_file = ca_dir.path().join("ca.pem");
    std::fs::write(&ca_file, ca_pem).expect("write ca");
    let url = format!("https://{addr}/notes.txt");

    // Without the CA (or with a CA file that is not there) the edge's certificate is not trusted.
    for missing in [None, Some(ca_dir.path().join("absent.pem"))] {
        let (_dir, ws) = workspace();
        let mut policy = test_policy();
        policy.ca_file = missing.clone();
        let error = prompt_blocks(
            &[file("notes.txt", "text/plain", url.clone())],
            &ws,
            &policy,
        )
        .await
        .expect_err("untrusted certificate");
        assert!(
            matches!(error, AttachmentError::Download { .. }),
            "{missing:?}: {error}"
        );
        assert!(!error.to_string().contains("/notes.txt"), "{error}");
    }

    // With it, the file comes through.
    let (dir, ws) = workspace();
    let mut policy = test_policy();
    policy.ca_file = Some(ca_file);
    let blocks = prompt_blocks(&[file("notes.txt", "text/plain", url)], &ws, &policy)
        .await
        .expect("trusted through the CA file");
    let value = serde_json::to_value(&blocks[0]).expect("json");
    assert_eq!(value["text"], "@.sm/attachments/notes.txt");
    assert_eq!(
        std::fs::read_to_string(attachments_dir(dir.path()).join("notes.txt")).expect("written"),
        NOTES
    );
}

#[test]
fn the_production_policy_takes_its_ca_from_ssl_cert_file() {
    // Read, not set: the variable is the process's, shared with the other tests.
    assert_eq!(
        FilePolicy::default().ca_file,
        std::env::var_os("SSL_CERT_FILE").map(std::path::PathBuf::from)
    );
}

// ---- the hub's own links in a cloud workspace (Dec 27 live test) ------------------------------

/// The production policy of a cloud workspace whose way to the hub is `base`. Names resolve to
/// the private address a Cloudflare sandbox gives every host, as they did in the live test.
fn sandbox_policy(base: &str) -> FilePolicy {
    let private: sidecar::bridge::files::Resolver =
        Arc::new(|_host: &str, _port: u16| Ok(vec!["fd00::119:1".parse().expect("ip")]));
    let mut policy = FilePolicy::default();
    policy.resolver = Some(private);
    policy.hub_attachments = Some(base.parse().expect("base"));
    policy
}

fn hub_link(id: &str) -> String {
    format!("https://hub.example.com/v1/attachments/org_1/{id}?exp=1&sig=abc123")
}

#[tokio::test]
async fn without_its_hub_base_a_sandbox_cannot_fetch_the_hubs_link() {
    // What Jacob saw: "attachment IMG_6002.png: host resolves to a non-public address".
    let mut policy = sandbox_policy("http://127.0.0.1:9");
    policy.hub_attachments = None;
    let (_dir, ws) = workspace();
    let parts = [file("IMG_6002.png", "image/png", hub_link("att_png"))];
    let error = prompt_blocks(&parts, &ws, &policy)
        .await
        .expect_err("refused");
    assert!(
        matches!(error, AttachmentError::NonPublicAddress { .. }),
        "{error}"
    );
}

#[tokio::test]
async fn a_sandbox_fetches_a_photo_and_a_file_from_the_hub_through_its_own_way_to_it() {
    let addr = serve().await;
    let policy = sandbox_policy(&format!("http://{addr}"));
    let (dir, ws) = workspace();
    let parts = [
        ContentPart::Text {
            text: "what is in this image?".to_owned(),
        },
        file("IMG_6002.png", "image/png", hub_link("att_png")),
        file("notes.txt", "text/plain", hub_link("att_txt")),
    ];
    let blocks = prompt_blocks(&parts, &ws, &policy).await.expect("fetched");
    assert_eq!(blocks.len(), 3);
    let image = serde_json::to_value(&blocks[1]).expect("json");
    assert_eq!(image["type"], "image");
    assert_eq!(image["data"], STANDARD.encode(PNG));
    let stored = std::fs::read(attachments_dir(dir.path()).join("notes.txt")).expect("stored");
    assert_eq!(stored, NOTES.as_bytes());
}

#[tokio::test]
async fn a_sandbox_keeps_the_public_address_rule_for_every_other_link() {
    let addr = serve().await;
    let policy = sandbox_policy(&format!("http://{addr}"));
    let (_dir, ws) = workspace();
    for url in [
        // Another path on the hub, another query, plain http, and another site.
        "https://hub.example.com/v1/attachments/org_1/att_png/upload?exp=1&sig=abc123".to_owned(),
        "https://hub.example.com/v1/attachments/org_1/att_png?exp=1&sig=abc&x=1".to_owned(),
        "http://hub.example.com/v1/attachments/org_1/att_png?exp=1&sig=abc123".to_owned(),
        "https://evil.example.com/image.png".to_owned(),
    ] {
        let parts = [file("pic.png", "image/png", url.clone())];
        let error = prompt_blocks(&parts, &ws, &policy)
            .await
            .expect_err("refused");
        assert!(
            matches!(
                error,
                AttachmentError::NonPublicAddress { .. } | AttachmentError::NotHttps { .. }
            ),
            "{url}: {error}"
        );
    }
}

#[test]
fn only_the_hubs_own_link_form_moves_to_the_base() {
    let base: reqwest::Url = "http://hub.internal".parse().unwrap();
    let moved =
        sidecar::bridge::files::hub_attachment_url(&hub_link("att_1").parse().unwrap(), &base)
            .expect("moved");
    assert_eq!(
        moved.as_str(),
        "http://hub.internal/v1/attachments/org_1/att_1?exp=1&sig=abc123"
    );
    // A file on an idea (Dec 29: none of them reached an agent in the cloud).
    let of_an_idea = "https://hub.example.com/v1/ideas/idea_1/files/file_1/content?exp=1&sig=a";
    let moved = sidecar::bridge::files::hub_attachment_url(&of_an_idea.parse().unwrap(), &base);
    assert_eq!(
        moved.expect("moved").as_str(),
        "http://hub.internal/v1/ideas/idea_1/files/file_1/content?exp=1&sig=a"
    );
    for url in [
        "https://hub.example.com/v1/attachments/org_1?exp=1&sig=a",
        "https://hub.example.com/v1/attachments/org_1/a/b?exp=1&sig=a",
        "https://hub.example.com/v1/attachments/org_1/att_1?sig=a",
        "https://hub.example.com/v1/attachments/org_1/att_1?exp=1&sig=a#x",
        "https://hub.example.com/v1/attachments/org%2F1/att_1?exp=1&sig=a",
        "https://hub.example.com/v1/ideas/idea_1/files/file_1?exp=1&sig=a",
        "https://hub.example.com/v1/ideas/idea_1/talks/talk_1/content?exp=1&sig=a",
    ] {
        assert!(
            sidecar::bridge::files::hub_attachment_url(&url.parse().unwrap(), &base).is_none(),
            "{url}"
        );
    }
}
