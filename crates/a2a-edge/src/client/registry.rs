//! BYO agent URLs and their Agent Cards, behind an SSRF guard (PLAN §4.2).
//!
//! A BYO agent's URL must be `https` with no user info and a host that is a public address: an
//! IP literal is checked as is, a name is resolved through [`Net::resolve`] (DNS-over-HTTPS in
//! the Worker) and every address it has must be public. The check runs when the agent is added
//! and again before every fetch, and a redirect is never followed by the transport: [`get_checked`]
//! reads `Location`, checks it the same way and fetches again, at most [`Limits::max_redirects`]
//! times. Bodies over [`Limits::max_bytes`] and fetches over [`Limits::timeout_ms`] fail.
//!
//! The name is resolved here and again by the platform's own fetch, so a name that changes its
//! answer between the two (DNS rebinding) is not caught by this check alone; on Workers, `fetch`
//! does not reach private networks, which covers that gap there.
//!
//! [`fetch_card`] fetches a card with `If-None-Match`, reads `Cache-Control`, decodes the card,
//! checks its interface URLs and verifies its signatures ([`super::jws`]).

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use protocol::a2a::AgentCard;
use serde_json::Value;
use url::{Host, Url};

use super::jws::{self, Verified};

/// The well-known path of an Agent Card under an agent's base URL (A2A §8.2).
pub const WELL_KNOWN_CARD: &str = "/.well-known/agent-card.json";
/// A card's freshness when it sends no `max-age` (seconds).
pub const DEFAULT_MAX_AGE_S: u64 = 3600;
/// The longest a card is kept without a fetch, whatever it says (seconds).
pub const MAX_AGE_CAP_S: u64 = 86_400;

/// Size, time and redirect bounds for one fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: usize,
    pub timeout_ms: u32,
    pub max_redirects: u8,
}

impl Default for Limits {
    /// 64 KiB, 5 s, 3 redirects: room for any real card or JWKS.
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024,
            timeout_ms: 5_000,
            max_redirects: 3,
        }
    }
}

/// What the guard allows besides public `https`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlPolicy {
    /// Local runs only (the hub's dev fixtures): `http` or `https` to a loopback IP literal, for
    /// a mock agent on `127.0.0.1`. Names never resolve to loopback, even then.
    pub allow_loopback: bool,
    /// A relayed agent (M2B-018): the URL its runner's user listed (`sm relay add`). Then the
    /// guard takes `http` or `https` to any host, private ones too, but only at or under that
    /// URL (`protocol::tunnel::relay::allows`), resolves nothing, and refuses every other URL,
    /// public ones included: every request of such an agent goes through its runner.
    pub relayed: Option<String>,
}

impl UrlPolicy {
    /// The guard for an agent relayed at `listed`.
    pub fn relayed(listed: impl Into<String>) -> Self {
        Self {
            allow_loopback: false,
            relayed: Some(listed.into()),
        }
    }
}

/// One answer from [`Net::get`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HttpResponse {
    pub status: u16,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// The first value of a header (`name` in lower case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Why a fetch failed in the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    Timeout,
    TooLarge,
    Other(String),
}

/// DNS and HTTP for the guard: `fetch` and DNS-over-HTTPS in the Worker, a fake in tests.
#[allow(async_fn_in_trait)]
pub trait Net {
    /// The A and AAAA answers for `host` (a name, never an IP literal). An empty list is "no
    /// such name".
    fn resolve(&self, host: &str) -> impl Future<Output = Result<Vec<IpAddr>, String>>;
    /// One `GET`, which must not follow redirects (a 3xx comes back as it is) and must give up
    /// after `limits.timeout_ms` or past `limits.max_bytes`.
    fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        limits: &Limits,
    ) -> impl Future<Output = Result<HttpResponse, NetError>>;
}

/// Why an agent URL or card was refused. [`RegistryError::code`] is the API error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    /// Not a URL the guard accepts (scheme, user info, host form).
    BadUrl(String),
    /// The host is, or resolves to, an address that is not public.
    NotPublic(String),
    /// The name did not resolve.
    Dns(String),
    Timeout,
    TooLarge,
    TooManyRedirects,
    /// The transport failed.
    Fetch(String),
    /// The final answer was not 200 (or 304 to a conditional fetch).
    Status(u16),
    /// The body is not an Agent Card.
    BadCard(String),
    /// The card is signed, and no signature verifies.
    BadSignature(String),
    /// The card was signed by the pinned key before and is not now.
    Unsigned,
    /// The card is signed, but not with the pinned key id.
    KidChanged {
        pinned: String,
        got: Vec<String>,
    },
}

impl RegistryError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadUrl(_) => "bad_url",
            Self::NotPublic(_) => "url_not_public",
            Self::Dns(_) => "dns_failed",
            Self::Timeout => "fetch_timeout",
            Self::TooLarge => "card_too_large",
            Self::TooManyRedirects => "too_many_redirects",
            Self::Fetch(_) => "fetch_failed",
            Self::Status(_) => "card_unavailable",
            Self::BadCard(_) => "bad_card",
            Self::BadSignature(_) => "bad_signature",
            Self::Unsigned => "card_unsigned",
            Self::KidChanged { .. } => "signing_key_changed",
        }
    }

    /// The HTTP status a route answers with: 400 for what the caller sent, 502 for what the
    /// agent's server did, 422 for a card that fails its checks.
    pub fn status(&self) -> u16 {
        match self {
            Self::BadUrl(_) | Self::NotPublic(_) => 400,
            Self::Dns(_)
            | Self::Timeout
            | Self::TooManyRedirects
            | Self::Fetch(_)
            | Self::Status(_) => 502,
            Self::TooLarge
            | Self::BadCard(_)
            | Self::BadSignature(_)
            | Self::Unsigned
            | Self::KidChanged { .. } => 422,
        }
    }
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadUrl(why) => write!(f, "bad agent URL: {why}"),
            Self::NotPublic(what) => write!(f, "{what} is not a public address"),
            Self::Dns(why) => write!(f, "DNS: {why}"),
            Self::Timeout => f.write_str("the agent did not answer in time"),
            Self::TooLarge => f.write_str("the answer is too large"),
            Self::TooManyRedirects => f.write_str("too many redirects"),
            Self::Fetch(why) => write!(f, "fetch failed: {why}"),
            Self::Status(status) => write!(f, "the agent answered HTTP {status}"),
            Self::BadCard(why) => write!(f, "not an Agent Card: {why}"),
            Self::BadSignature(why) => write!(f, "the card's signature does not verify: {why}"),
            Self::Unsigned => f.write_str("the card was signed before and is not now"),
            Self::KidChanged { pinned, got } => write!(
                f,
                "the card is signed with key {} instead of the pinned key {pinned}",
                got.join(", ")
            ),
        }
    }
}

impl std::error::Error for RegistryError {}

// ---- addresses ------------------------------------------------------------------------------

/// Whether `ip` is a public unicast address: not loopback, private, link-local, shared (CGNAT),
/// documentation, benchmarking, multicast, reserved, or an IPv6 form that embeds or translates
/// to IPv4 (mapped, compatible, NAT64, 6to4, Teredo).
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Global unicast is 2000::/3; everything else (loopback, unspecified, mapped, compatible,
    // NAT64 64:ff9b::/96, unique local, link local, multicast, discard) is out.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    !(
        // 2001::/23: IETF protocol assignments (Teredo 2001::/32, ORCHID, ...).
        (s[0] == 0x2001 && s[1] < 0x0200)
        // 2001:db8::/32 documentation.
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        // 2002::/16 6to4: reaches an IPv4 address.
        || s[0] == 0x2002
        // 3fff::/20 documentation.
        || (s[0] == 0x3fff && s[1] < 0x1000)
    )
}

// ---- URLs -----------------------------------------------------------------------------------

/// A URL that passed [`check_url`]: `https` (or loopback under [`UrlPolicy::allow_loopback`]),
/// no user info, no fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub url: Url,
    /// An IP literal (checked already) or a name to resolve.
    pub ip: Option<IpAddr>,
}

impl Target {
    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    /// `scheme://host[:port]`.
    pub fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }
}

/// Names that are never public, whatever they resolve to.
fn local_name(name: &str) -> bool {
    let name = name.trim_end_matches('.');
    !name.contains('.')
        || [
            "localhost",
            "local",
            "internal",
            "intranet",
            "lan",
            "home.arpa",
            "corp",
        ]
        .iter()
        .any(|suffix| name == *suffix || name.ends_with(&format!(".{suffix}")))
}

/// The syntactic half of the guard: the scheme, user info and host form, and an IP literal's
/// address. A name still has to [`resolve_public`].
pub fn check_url(raw: &str, policy: &UrlPolicy) -> Result<Target, RegistryError> {
    let mut url =
        Url::parse(raw.trim()).map_err(|error| RegistryError::BadUrl(error.to_string()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RegistryError::BadUrl("a URL with user info".into()));
    }
    url.set_fragment(None);
    if let Some(listed) = &policy.relayed {
        if !protocol::tunnel::relay::allows(listed, url.as_str()) {
            return Err(RegistryError::BadUrl(format!(
                "{url} is not at or under the relayed URL {listed}"
            )));
        }
        return Ok(Target { url, ip: None });
    }
    let ip = match url.host() {
        None => return Err(RegistryError::BadUrl("a URL with no host".into())),
        Some(Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
        Some(Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
        Some(Host::Domain(name)) => {
            if local_name(&name.to_ascii_lowercase()) {
                return Err(RegistryError::NotPublic(name.to_owned()));
            }
            None
        }
    };
    let loopback = policy.allow_loopback && ip.is_some_and(|ip| ip.is_loopback());
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        other => {
            return Err(RegistryError::BadUrl(format!(
                "the scheme must be https, not {other}"
            )));
        }
    }
    if let Some(ip) = ip
        && !loopback
        && !is_public(ip)
    {
        return Err(RegistryError::NotPublic(ip.to_string()));
    }
    Ok(Target { url, ip })
}

/// The DNS half of the guard: a name must resolve, and to public addresses only (one private
/// answer refuses the name).
pub async fn resolve_public(net: &impl Net, target: &Target) -> Result<(), RegistryError> {
    if target.ip.is_some() {
        return Ok(());
    }
    let host = target.host();
    let addresses = net.resolve(host).await.map_err(RegistryError::Dns)?;
    if addresses.is_empty() {
        return Err(RegistryError::Dns(format!(
            "{host} has no A or AAAA record"
        )));
    }
    if let Some(private) = addresses.iter().find(|ip| !is_public(**ip)) {
        return Err(RegistryError::NotPublic(format!("{host} ({private})")));
    }
    Ok(())
}

/// The URL of an agent's card: `url` itself when its path ends in `agent-card.json`, else
/// [`WELL_KNOWN_CARD`] under it.
pub fn card_url(raw: &str, policy: &UrlPolicy) -> Result<Target, RegistryError> {
    let target = check_url(raw, policy)?;
    if target.url.path().ends_with("agent-card.json") {
        return Ok(target);
    }
    let mut url = target.url;
    let path = format!("{}{WELL_KNOWN_CARD}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    Ok(Target { url, ip: target.ip })
}

/// `GET` through the guard: each URL (the first and every redirect's `Location`) is checked and
/// resolved before it is fetched. Answers the last URL and its non-redirect response.
pub async fn get_checked(
    net: &impl Net,
    url: &str,
    headers: &[(&str, &str)],
    policy: &UrlPolicy,
    limits: &Limits,
) -> Result<(Target, HttpResponse), RegistryError> {
    let mut target = check_url(url, policy)?;
    let mut redirects = 0;
    loop {
        // A relayed URL is the runner's to reach; it was checked against its list above.
        if policy.relayed.is_none() {
            resolve_public(net, &target).await?;
        }
        let response = net
            .get(target.url.as_str(), headers, limits)
            .await
            .map_err(|error| match error {
                NetError::Timeout => RegistryError::Timeout,
                NetError::TooLarge => RegistryError::TooLarge,
                NetError::Other(why) => RegistryError::Fetch(why),
            })?;
        if response.body.len() > limits.max_bytes {
            return Err(RegistryError::TooLarge);
        }
        if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Ok((target, response));
        }
        if redirects >= limits.max_redirects {
            return Err(RegistryError::TooManyRedirects);
        }
        redirects += 1;
        let location = response
            .header("location")
            .ok_or_else(|| RegistryError::Fetch("a redirect without Location".into()))?;
        let next = target
            .url
            .join(location)
            .map_err(|error| RegistryError::BadUrl(format!("redirect: {error}")))?;
        target = check_url(next.as_str(), policy)?;
    }
}

// ---- cards ----------------------------------------------------------------------------------

/// How long a fetched card stays fresh, from its `Cache-Control`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePolicy {
    /// Seconds; 0 for `no-store` / `no-cache` (fetch every time it is needed).
    pub max_age_s: u64,
}

impl CachePolicy {
    /// `no-store` or `no-cache` is 0; `max-age=N` is N (at most [`MAX_AGE_CAP_S`]); no
    /// directive is [`DEFAULT_MAX_AGE_S`].
    pub fn from_header(cache_control: Option<&str>) -> Self {
        let mut max_age = None;
        for directive in cache_control.unwrap_or_default().split(',') {
            let directive = directive.trim().to_ascii_lowercase();
            if directive == "no-store" || directive == "no-cache" {
                return Self { max_age_s: 0 };
            }
            if let Some(seconds) = directive.strip_prefix("max-age=") {
                max_age = seconds.trim_matches('"').parse::<u64>().ok();
            }
        }
        Self {
            max_age_s: max_age.unwrap_or(DEFAULT_MAX_AGE_S).min(MAX_AGE_CAP_S),
        }
    }
}

/// What a card fetch asks for.
#[derive(Debug, Clone, Default)]
pub struct CardRequest<'a> {
    /// The agent's URL or its card's (see [`card_url`]).
    pub url: &'a str,
    /// The `ETag` of the card kept, for `If-None-Match`.
    pub etag: Option<&'a str>,
    /// The key id the kept card was signed with: a new card must be signed with it too.
    pub pinned_kid: Option<&'a str>,
}

/// A card that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchedCard {
    /// The card URL it came from, after redirects.
    pub url: String,
    /// The card as served.
    pub card: Value,
    pub name: String,
    pub etag: Option<String>,
    pub cache: CachePolicy,
    /// The signature that verified, if the card is signed.
    pub signature: Option<Verified>,
}

/// The answer to [`fetch_card`].
#[derive(Debug, Clone, PartialEq)]
pub enum CardFetch {
    /// `304`: the kept card is still the card.
    NotModified { cache: CachePolicy },
    /// A card (boxed: it is far larger than the other answer).
    Fresh(Box<FetchedCard>),
}

/// Fetches, decodes and checks an Agent Card: the guard on the card URL and on each redirect,
/// the size and time bounds, the card's shape, its interface URLs (they must pass
/// [`check_url`]), and its signatures (with the JWKS fetched through the guard too).
pub async fn fetch_card(
    net: &impl Net,
    request: &CardRequest<'_>,
    policy: &UrlPolicy,
    limits: &Limits,
) -> Result<CardFetch, RegistryError> {
    let start = card_url(request.url, policy)?;
    let mut headers = vec![("accept", "application/json")];
    if let Some(etag) = request.etag {
        headers.push(("if-none-match", etag));
    }
    let (target, response) = get_checked(net, start.url.as_str(), &headers, policy, limits).await?;
    let cache = CachePolicy::from_header(response.header("cache-control"));
    if response.status == 304 && request.etag.is_some() {
        return Ok(CardFetch::NotModified { cache });
    }
    if response.status != 200 {
        return Err(RegistryError::Status(response.status));
    }
    let card: Value = serde_json::from_slice(&response.body)
        .map_err(|error| RegistryError::BadCard(error.to_string()))?;
    if !card.is_object() {
        return Err(RegistryError::BadCard(
            "the card is not a JSON object".into(),
        ));
    }
    let typed: AgentCard = serde_json::from_value(card.clone())
        .map_err(|error| RegistryError::BadCard(error.to_string()))?;
    if typed.name.trim().is_empty() {
        return Err(RegistryError::BadCard("the card has no name".into()));
    }
    if typed.supported_interfaces.is_empty() {
        return Err(RegistryError::BadCard(
            "the card has no supportedInterfaces".into(),
        ));
    }
    for interface in &typed.supported_interfaces {
        check_url(&interface.url, policy).map_err(|error| {
            RegistryError::BadCard(format!("interface {}: {error}", interface.url))
        })?;
    }
    let signature =
        jws::verify_card(net, &card, &target, request.pinned_kid, policy, limits).await?;
    Ok(CardFetch::Fresh(Box::new(FetchedCard {
        url: target.url.to_string(),
        name: typed.name,
        card,
        etag: response.header("etag").map(str::to_owned),
        cache,
        signature,
    })))
}
