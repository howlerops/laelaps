//! User file parts → ACP prompt blocks (PLAN-v2 §4.1, client-api.md §5.6).
//!
//! A `{type:"file"}` part is a signed https URL the hub made reachable. [`prompt_blocks`]
//! fetches each one and turns it into ACP content:
//!
//! - an image (`image/png`, `image/jpeg`, `image/gif`, `image/webp`) becomes an ACP `image`
//!   block with the bytes base64-encoded, by the type its magic bytes say
//!   ([`AttachmentError::ImageMismatch`] otherwise), and made smaller when agents take none so
//!   large ([`readable::fit`]);
//! - any other file is written to `<workspace>/.sm/attachments/<sanitized name>` and the
//!   prompt carries an `@.sm/attachments/<name>` reference, relative to the workspace. A PDF gets
//!   `<name>.txt` beside it, with its words page by page, and the prompt says what is missing
//!   ([`readable`]).
//!
//! Fetching is guarded:
//!
//! - only `https` URLs are fetched ([`AttachmentError::NotHttps`]);
//! - the host is resolved here and every resolved address must be public
//!   ([`AttachmentError::NonPublicAddress`]); the connection is pinned to the addresses that
//!   were checked, and redirects are not followed, so a later DNS answer cannot move the
//!   request to a private address;
//! - the body is capped (default 20 MB, `Content-Length` checked up front and the streamed
//!   byte count checked as it arrives), and an optional `sha256` is verified.
//!
//! A failure is reported as an [`AttachmentError`] whose [`AttachmentError::code`] is
//! `attachment`; the caller fails the task with it before any prompt reaches the agent. Error
//! messages never contain the URL, since a signed URL carries a credential in its query.
//!
//! **Test-only allowance.** A policy built by `FilePolicy::loopback_for_tests` lets the `http`
//! scheme and loopback addresses through, so the tests can use a local plain-HTTP server. The
//! allowance is a private field: outside this module the only way to set it is that
//! constructor, which is compiled only with the `test-support` feature. The production default
//! ([`FilePolicy::default`]) never sets it.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use protocol::acp::ContentBlock;
use protocol::tunnel::ContentPart;
use reqwest::Url;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::readable;
use crate::acp::fs::{FsError, Workspace};

/// Default cap on one attachment (client-api.md §5.6: ≤ 20 MB).
pub const DEFAULT_MAX_BYTES: u64 = 20 * 1024 * 1024;

/// The workspace directory non-image attachments are written to.
pub const ATTACHMENT_DIR: &str = ".sm/attachments";

/// What `.sm/.gitignore` holds (written beside the attachments): everything in `.sm/` stays out of
/// git, so a file someone attached is never committed, pushed or put in a pull request, whoever
/// commits (the pull request step's `git add -A`, or the agent itself).
pub const SM_GITIGNORE: &str =
    "# Laelaps keeps attached files here. They are never committed.\n*\n";

/// The `RunError` code of a failed attachment.
pub const ATTACHMENT_CODE: &str = "attachment";

/// Maximum longest name kept, in characters, before the extension.
const MAX_STEM_CHARS: usize = 100;

/// Most suffixes tried when a name is taken.
const MAX_DEDUPE: u32 = 1_000;

/// Host resolution. The default asks the system resolver; tests inject their own.
pub type Resolver = Arc<dyn Fn(&str, u16) -> io::Result<Vec<IpAddr>> + Send + Sync>;

/// What the attachment fetch is allowed to do.
#[derive(Clone)]
/// The allowance for `http` and loopback cannot be set from outside the crate: the field is
/// private, so a struct literal that names it does not compile.
///
/// ```compile_fail
/// use sidecar::bridge::files::FilePolicy;
/// let policy = FilePolicy { insecure_loopback_for_tests: true, ..FilePolicy::default() };
/// ```
pub struct FilePolicy {
    /// Largest attachment accepted, in bytes.
    pub max_bytes: u64,
    /// Whole-download timeout.
    pub timeout: Duration,
    /// TEST ONLY. Allows `http` URLs and loopback addresses. Private, so a policy with it can
    /// only come from `FilePolicy::loopback_for_tests` (feature `test-support`);
    /// [`FilePolicy::default`] leaves it `false`.
    insecure_loopback_for_tests: bool,
    /// Host resolver. `None` uses the system resolver.
    pub resolver: Option<Resolver>,
    /// A PEM bundle of extra CA roots the download trusts, besides the public ones: in a cloud
    /// workspace the outbound handler's, which terminates the sandbox's HTTPS (M1A-017a, as
    /// `repo::GithubIssues`). [`FilePolicy::default`] takes it from `SSL_CERT_FILE`; a path that
    /// does not exist adds nothing.
    pub ca_file: Option<PathBuf>,
    /// A cloud workspace's own way to the hub (`http://hub.internal`, M1A-016). Its sandbox has
    /// no open internet, and its names resolve to private addresses, so the hub's public
    /// attachment links can never be fetched there (Dec 27 live test: "host resolves to a
    /// non-public address"). With this set, a link in the hub's own attachment form
    /// (`/v1/attachments/{org}/{id}?exp&sig`) is fetched from this base instead: only that path,
    /// still checked by the hub's signature and by the size and SHA-256 checks here. Every
    /// other link keeps the https and public-address rules. `None` everywhere but a sandbox.
    pub hub_attachments: Option<Url>,
}

impl Default for FilePolicy {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            timeout: Duration::from_secs(60),
            insecure_loopback_for_tests: false,
            resolver: None,
            ca_file: std::env::var_os("SSL_CERT_FILE").map(PathBuf::from),
            hub_attachments: None,
        }
    }
}

impl std::fmt::Debug for FilePolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilePolicy")
            .field("max_bytes", &self.max_bytes)
            .field("timeout", &self.timeout)
            .field(
                "insecure_loopback_for_tests",
                &self.insecure_loopback_for_tests,
            )
            .field("resolver", &self.resolver.is_some())
            .field("ca_file", &self.ca_file)
            .field("hub_attachments", &self.hub_attachments)
            .finish()
    }
}

impl FilePolicy {
    /// Whether this policy lets `http` URLs and loopback addresses through. Only a policy from
    /// `FilePolicy::loopback_for_tests` does.
    pub fn allows_loopback(&self) -> bool {
        self.insecure_loopback_for_tests
    }

    /// TEST ONLY: the production policy with the test allowance (`http` and loopback) and a
    /// `max_bytes` cap. Compiled only with the `test-support` feature, which only the e2e check
    /// enables; `runner::server::run` always uses [`FilePolicy::default`].
    #[cfg(feature = "test-support")]
    pub fn loopback_for_tests(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            insecure_loopback_for_tests: true,
            ..Self::default()
        }
    }
}

/// Why a file part could not become prompt content.
#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
    #[error("attachment {name}: URL must be https")]
    NotHttps { name: String },
    #[error("attachment {name}: URL is not valid")]
    InvalidUrl { name: String },
    #[error("attachment {name}: host did not resolve")]
    Unresolved { name: String },
    #[error("attachment {name}: host resolves to a non-public address")]
    NonPublicAddress { name: String },
    #[error("attachment {name}: larger than {max} bytes")]
    TooLarge { name: String, max: u64 },
    #[error("attachment {name}: download failed: {message}")]
    Download { name: String, message: String },
    #[error("attachment {name}: server answered HTTP {status}")]
    Status { name: String, status: u16 },
    #[error("attachment {name}: sha256 does not match")]
    Sha256Mismatch { name: String },
    #[error("attachment {name}: bytes do not match the declared image type")]
    ImageMismatch { name: String },
    #[error("attachment {name}: could not be stored: {message}")]
    Store { name: String, message: String },
    #[error("prompt content could not be encoded: {0}")]
    Encode(#[from] serde_json::Error),
}

impl AttachmentError {
    /// The `RunError` code: `attachment`, or `protocol` for a content that cannot be encoded.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Encode(_) => "protocol",
            _ => ATTACHMENT_CODE,
        }
    }
}

/// Turns the parts of a `prompt`/`dispatch` into ACP content blocks, in order. Text parts
/// pass through; file parts are fetched and stored as described in the module docs.
pub async fn prompt_blocks(
    parts: &[ContentPart],
    workspace: &Workspace,
    policy: &FilePolicy,
) -> Result<Vec<ContentBlock>, AttachmentError> {
    let mut blocks = Vec::with_capacity(parts.len());
    for part in parts {
        let value = match part {
            ContentPart::Text { text } => json!({ "type": "text", "text": text }),
            ContentPart::File {
                name,
                mime_type,
                url,
                size,
                sha256,
            } => {
                file_block(
                    name,
                    mime_type,
                    url,
                    *size,
                    sha256.as_deref(),
                    workspace,
                    policy,
                )
                .await?
            }
        };
        blocks.push(serde_json::from_value(value)?);
    }
    Ok(blocks)
}

async fn file_block(
    name: &str,
    mime_type: &str,
    url: &str,
    size: Option<u64>,
    sha256: Option<&str>,
    workspace: &Workspace,
    policy: &FilePolicy,
) -> Result<serde_json::Value, AttachmentError> {
    if let Some(size) = size
        && size > policy.max_bytes
    {
        return Err(AttachmentError::TooLarge {
            name: name.to_owned(),
            max: policy.max_bytes,
        });
    }
    let bytes = fetch(name, url, policy).await?;
    if let Some(expected) = sha256
        && !sha256_hex(&bytes).eq_ignore_ascii_case(expected.trim())
    {
        return Err(AttachmentError::Sha256Mismatch {
            name: name.to_owned(),
        });
    }
    if let Some(image) = image_mime(mime_type) {
        // What the harness is told is what the bytes are: a phone or a chat app can call a JPEG a PNG.
        let is = |mime: &&str| has_image_magic(mime, &bytes);
        let Some(image) = [image].into_iter().chain(IMAGE_TYPES).find(is) else {
            return Err(AttachmentError::ImageMismatch {
                name: name.to_owned(),
            });
        };
        let (image, bytes) = readable::fit(image, bytes).await;
        return Ok(json!({
            "type": "image",
            "data": STANDARD.encode(&bytes),
            "mimeType": image,
        }));
    }
    let relative = store(name, &bytes, workspace).await?;
    if is_pdf(mime_type, &bytes) {
        let pdf = readable::pdf(bytes).await;
        let beside = match readable::words(&pdf) {
            Some(words) => {
                Some(store(&format!("{relative}.txt"), words.as_bytes(), workspace).await?)
            }
            None => None,
        };
        let about = readable::about(&pdf, &relative, beside.as_deref());
        return Ok(json!({ "type": "text", "text": about }));
    }
    Ok(json!({ "type": "text", "text": format!("@{relative}") }))
}

/// Whether a file is a PDF, or says it is one.
fn is_pdf(mime_type: &str, bytes: &[u8]) -> bool {
    let mime = mime_type.split(';').next().unwrap_or_default().trim();
    mime.eq_ignore_ascii_case("application/pdf") || bytes.starts_with(b"%PDF-")
}

/// The image types that ACP image blocks carry.
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// The canonical image MIME type, if `mime_type` names one of the four image types ACP
/// image blocks carry. Parameters (`; charset=…`) and case are ignored.
pub fn image_mime(mime_type: &str) -> Option<&'static str> {
    let essence = mime_type.split(';').next()?.trim().to_ascii_lowercase();
    IMAGE_TYPES.into_iter().find(|mime| *mime == essence)
}

/// Whether `bytes` start with the magic number of the image type `mime` (one of the four
/// [`image_mime`] types). WebP is a RIFF container, so its `WEBP` form tag is checked too.
pub fn has_image_magic(mime: &str, bytes: &[u8]) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

/// Downloads an attachment under the policy. Returns the body, at most `policy.max_bytes`.
pub async fn fetch(name: &str, url: &str, policy: &FilePolicy) -> Result<Vec<u8>, AttachmentError> {
    let invalid = || AttachmentError::InvalidUrl {
        name: name.to_owned(),
    };
    let parsed = Url::parse(url).map_err(|_| invalid())?;
    if let Some(internal) = policy
        .hub_attachments
        .as_ref()
        .and_then(|base| hub_attachment_url(&parsed, base))
    {
        // The hub's own link, through the workspace's own way to the hub: no lookup and no
        // proxy, and no redirect, so it cannot lead anywhere else.
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(policy.timeout)
            .build()
            .map_err(|error| AttachmentError::Download {
                name: name.to_owned(),
                message: error.without_url().to_string(),
            })?;
        return download(name, &client, internal, policy).await;
    }
    match parsed.scheme() {
        "https" => {}
        "http" if policy.insecure_loopback_for_tests => {}
        _ => {
            return Err(AttachmentError::NotHttps {
                name: name.to_owned(),
            });
        }
    }
    let host = parsed.host_str().ok_or_else(invalid)?;
    let port = parsed.port_or_known_default().ok_or_else(invalid)?;

    // An IP literal needs no lookup; a name is resolved here so its addresses can be checked
    // and then pinned on the connection.
    let literal = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .ok();
    let addresses = match literal {
        Some(ip) => vec![ip],
        None => resolve(name, host, port, policy).await?,
    };
    if addresses.is_empty() {
        return Err(AttachmentError::Unresolved {
            name: name.to_owned(),
        });
    }
    if addresses
        .iter()
        .any(|ip| !allowed_address(*ip, policy.insecure_loopback_for_tests))
    {
        return Err(AttachmentError::NonPublicAddress {
            name: name.to_owned(),
        });
    }

    let mut builder = reqwest::Client::builder()
        // A proxy would connect to a host this check did not see; connect directly.
        .no_proxy()
        // A redirect could lead to an address that was never checked.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(policy.timeout);
    // The CA file exists only while the outbound handler is on; without it the public roots do.
    if let Some(path) = policy.ca_file.as_deref().filter(|p| p.exists()) {
        let ca_error = |message: String| AttachmentError::Download {
            name: name.to_owned(),
            message: format!("{}: {message}", path.display()),
        };
        let pem = std::fs::read(path).map_err(|e| ca_error(e.to_string()))?;
        for cert in
            reqwest::Certificate::from_pem_bundle(&pem).map_err(|e| ca_error(e.to_string()))?
        {
            builder = builder.add_root_certificate(cert);
        }
    }
    if literal.is_none() {
        let pinned: Vec<SocketAddr> = addresses
            .iter()
            .map(|ip| SocketAddr::new(*ip, port))
            .collect();
        builder = builder.resolve_to_addrs(host, &pinned);
    }
    let client = builder.build().map_err(|error| AttachmentError::Download {
        name: name.to_owned(),
        message: error.without_url().to_string(),
    })?;
    download(name, &client, parsed, policy).await
}

/// The hub's own link to a file, moved onto `base`: an attachment's
/// (`https://<hub>/v1/attachments/{org}/{id}?exp=..&sig=..`, as `hub::attachments` signs it) or that of
/// a file on an idea (`/v1/ideas/{idea}/files/{file}/content`, as `hub::ideas::files` does). `None` for
/// any other link.
pub fn hub_attachment_url(url: &Url, base: &Url) -> Option<Url> {
    if url.scheme() != "https" || url.fragment().is_some() {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.collect();
    let (one, two) = match segments.as_slice() {
        ["v1", "attachments", org, id] => (org, id),
        ["v1", "ideas", idea, "files", file, "content"] => (idea, file),
        _ => return None,
    };
    let id_like = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if !id_like(one) || !id_like(two) {
        return None;
    }
    let keys: Vec<String> = url.query_pairs().map(|(key, _)| key.into_owned()).collect();
    if keys.len() != 2 || !keys.iter().any(|k| k == "exp") || !keys.iter().any(|k| k == "sig") {
        return None;
    }
    let mut moved = base.join(url.path()).ok()?;
    moved.set_query(url.query());
    Some(moved)
}

/// GETs `url` with `client`: a success status and at most `policy.max_bytes` of body.
async fn download(
    name: &str,
    client: &reqwest::Client,
    url: Url,
    policy: &FilePolicy,
) -> Result<Vec<u8>, AttachmentError> {
    let download = |error: reqwest::Error| AttachmentError::Download {
        name: name.to_owned(),
        message: error.without_url().to_string(),
    };
    let mut response = client.get(url).send().await.map_err(download)?;
    let status = response.status();
    if !status.is_success() {
        return Err(AttachmentError::Status {
            name: name.to_owned(),
            status: status.as_u16(),
        });
    }
    let too_large = || AttachmentError::TooLarge {
        name: name.to_owned(),
        max: policy.max_bytes,
    };
    if response
        .content_length()
        .is_some_and(|length| length > policy.max_bytes)
    {
        return Err(too_large());
    }
    // Without a Content-Length the body is counted as it streams in; the download stops at
    // the first chunk that crosses the cap.
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(download)? {
        let total = body.len() as u64 + chunk.len() as u64;
        if total > policy.max_bytes {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn resolve(
    name: &str,
    host: &str,
    port: u16,
    policy: &FilePolicy,
) -> Result<Vec<IpAddr>, AttachmentError> {
    let resolved = match &policy.resolver {
        Some(resolver) => resolver(host, port),
        None => tokio::net::lookup_host((host, port))
            .await
            .map(|addresses| addresses.map(|address| address.ip()).collect()),
    };
    resolved.map_err(|_| AttachmentError::Unresolved {
        name: name.to_owned(),
    })
}

/// Whether a connection to `ip` is allowed: public addresses always, loopback only under the
/// test allowance.
fn allowed_address(ip: IpAddr, insecure_loopback_for_tests: bool) -> bool {
    if insecure_loopback_for_tests && ip.is_loopback() {
        return true;
    }
    is_public(ip)
}

/// Whether `ip` is a globally routable address. Private, loopback, link-local, shared
/// (CGNAT), documentation, benchmarking, multicast, reserved and unspecified addresses are
/// not. IPv4-mapped and NAT64 IPv6 addresses are judged by their embedded IPv4 address.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let shared = a == 100 && (64..=127).contains(&b);
    let benchmarking = a == 198 && (b == 18 || b == 19);
    let documentation = (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113);
    !(a == 0
        || a == 10
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && c == 0)
        || shared
        || benchmarking
        || documentation
        || a >= 224)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let segments = ip.segments();
    // NAT64 well-known prefix 64:ff9b::/96 carries an IPv4 address in its last 32 bits.
    if segments[0] == 0x64 && segments[1] == 0xff9b && segments[2..6] == [0, 0, 0, 0] {
        let [a, b] = [segments[6], segments[7]];
        let v4 = Ipv4Addr::new((a >> 8) as u8, a as u8, (b >> 8) as u8, b as u8);
        return is_public_v4(v4);
    }
    let unique_local = (segments[0] & 0xfe00) == 0xfc00;
    let link_local = (segments[0] & 0xffc0) == 0xfe80;
    let multicast = (segments[0] & 0xff00) == 0xff00;
    let documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    // `::/96` (the deprecated IPv4-compatible form) and `::` itself.
    let compatible = segments[..6] == [0, 0, 0, 0, 0, 0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || compatible
        || unique_local
        || link_local
        || multicast
        || documentation)
}

/// Writes an attachment into `<workspace>/.sm/attachments/` under a sanitized name, never
/// over an existing file. Returns the path relative to the workspace.
async fn store(name: &str, bytes: &[u8], workspace: &Workspace) -> Result<String, AttachmentError> {
    let store_error = |message: String| AttachmentError::Store {
        name: name.to_owned(),
        message,
    };
    let dir = workspace
        .resolve(Path::new(ATTACHMENT_DIR))
        .map_err(|error: FsError| store_error(error.to_string()))?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| store_error(error.to_string()))?;
    // Before the file is there: `.sm/` is ignored by git, so nothing attached gets committed.
    if let Some(sm) = dir.parent() {
        keep_out_of_git(sm)
            .await
            .map_err(|error| store_error(error.to_string()))?;
    }

    let base = sanitize_name(name);
    let (stem, extension) = split_extension(&base);
    for attempt in 1..=MAX_DEDUPE {
        let file_name = match (attempt, extension) {
            (1, _) => base.clone(),
            (n, Some(ext)) => format!("{stem}-{n}.{ext}"),
            (n, None) => format!("{stem}-{n}"),
        };
        let path: PathBuf = dir.join(&file_name);
        let opened = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await;
        match opened {
            Ok(mut file) => {
                file.write_all(bytes)
                    .await
                    .map_err(|error| store_error(error.to_string()))?;
                file.flush()
                    .await
                    .map_err(|error| store_error(error.to_string()))?;
                return Ok(format!("{ATTACHMENT_DIR}/{file_name}"));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(store_error(error.to_string())),
        }
    }
    Err(store_error("too many files with this name".to_owned()))
}

/// Writes [`SM_GITIGNORE`] as `sm/.gitignore` unless one is there.
pub async fn keep_out_of_git(sm: &Path) -> io::Result<()> {
    let opened = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(sm.join(".gitignore"))
        .await;
    match opened {
        Ok(mut file) => {
            file.write_all(SM_GITIGNORE.as_bytes()).await?;
            file.flush().await
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// A file name that is safe to create inside the attachments directory: the last path
/// component of `name`, reduced to ASCII letters, digits, `.`, `-` and `_`, with no leading
/// dot (so no `..`, no hidden file) and never empty.
pub fn sanitize_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mapped: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = mapped.trim_start_matches('.');
    if trimmed.is_empty() {
        return "attachment".to_owned();
    }
    let (stem, extension) = split_extension(trimmed);
    let stem: String = stem.chars().take(MAX_STEM_CHARS).collect();
    match extension {
        Some(ext) if !stem.is_empty() => format!("{stem}.{ext}"),
        _ => stem,
    }
}

/// Splits `name` at its last dot. A dot at the start or the end gives no extension.
fn split_extension(name: &str) -> (&str, Option<&str>) {
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => {
            (&name[..index], Some(&name[index + 1..]))
        }
        _ => (name, None),
    }
}
