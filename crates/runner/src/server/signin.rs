//! The phone's way in for `sm rc`: the hub's web address, printed as a terminal QR code and as a
//! URL, at start and again on every `SIGUSR1` (unix). The phone opens the app there and signs in
//! by email (a magic link to the one allowed address; the hub's `auth::email`). Nothing secret
//! is printed and the hub is not asked for anything.

use std::sync::Arc;

use anyhow::Result;
use tokio::task::JoinHandle;

use crate::host::{HostMode, plain_ws_allowed};
use crate::login::Login;
use crate::login::flow::{normalize_hub, qr_text};

/// Where the address block is printed. The terminal in `sm`; tests collect it.
pub type Sink = Arc<dyn Fn(&str) + Send + Sync>;

/// The block printed for the hub's web address: the QR code, then the URL.
fn render(url: &str) -> String {
    let mut block = String::from("\nOn your phone, open Laelaps and sign in with your email:\n\n");
    if let Some(qr) = qr_text(url) {
        block.push_str(&qr);
        block.push_str("\n\n");
    }
    block.push_str(&format!("    {url}\n\n"));
    block
}

/// The tunnel's `ws(s)` form of the hub, which the stored login may name, as `http(s)`.
fn http_form(hub: &str) -> String {
    let hub = hub.trim();
    if let Some(rest) = hub.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = hub.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        hub.to_owned()
    }
}

/// The HTTP base of the hub, for a person to open.
pub(super) fn http_base(hub: &str) -> Result<String> {
    normalize_hub(&http_form(hub))
}

/// Where an agent on this machine reaches the hub's tools (`/mcp/fleet`): [`http_base`], and in a
/// cloud workspace also `http://hub.internal`, the way its tunnel goes ([`plain_ws_allowed`]).
/// [`http_base`] refuses that one, so until Dec 29 no agent in the cloud had a tool of Laelaps.
pub(super) fn tools_base(mode: HostMode, hub: &str) -> Result<String> {
    let http = http_form(hub);
    let internal = reqwest::Url::parse(&http).is_ok_and(|url| {
        url.scheme() == "http"
            && url
                .host_str()
                .is_some_and(|host| plain_ws_allowed(mode, host))
    });
    if internal {
        return Ok(http.trim_end_matches('/').to_owned());
    }
    normalize_hub(&http)
}

/// Prints the hub's address now and on every `SIGUSR1` until the returned task is aborted.
pub(super) fn spawn(sink: Sink, login: Login) -> JoinHandle<()> {
    #[cfg(unix)]
    let mut usr1 =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1()).ok();
    tokio::spawn(async move {
        let url = match http_base(&login.hub) {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!("no address to print for the phone: {error}");
                return;
            }
        };
        let block = render(&url);
        sink(&block);
        #[cfg(unix)]
        if let Some(usr1) = usr1.as_mut() {
            while usr1.recv().await.is_some() {
                sink(&block);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tunnel_form_of_the_hub_maps_to_http() {
        assert_eq!(
            http_base("wss://hub.example/").unwrap(),
            "https://hub.example"
        );
        assert_eq!(
            http_base("ws://127.0.0.1:8787").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(
            http_base("https://hub.example").unwrap(),
            "https://hub.example"
        );
        // The credential never crosses the network in clear.
        assert!(http_base("ws://hub.example").is_err());
        assert!(http_base("http://hub.example").is_err());
    }

    /// Dec 29, the first real question in the cloud: Teumi had none of the idea's tools there.
    #[test]
    fn an_agent_in_the_cloud_reaches_the_hubs_tools() {
        let cloud = |hub| tools_base(HostMode::Sandbox, hub);
        assert_eq!(cloud("http://hub.internal").unwrap(), "http://hub.internal");
        assert_eq!(cloud("ws://hub.internal/").unwrap(), "http://hub.internal");
        assert_eq!(cloud("wss://hub.example").unwrap(), "https://hub.example");
        assert!(cloud("http://hub.example").is_err());
        assert!(cloud("http://hub.internal.example.com").is_err());
        // On a person's computer that name is nobody's.
        assert!(tools_base(HostMode::Local, "http://hub.internal").is_err());
        assert_eq!(
            tools_base(HostMode::Local, "ws://127.0.0.1:8787").unwrap(),
            "http://127.0.0.1:8787"
        );
    }

    #[test]
    fn the_block_has_the_qr_and_the_url() {
        let block = render("https://hub.example");
        assert!(block.contains("    https://hub.example\n"));
        assert!(
            block.contains('\u{2580}') || block.contains('\u{2584}') || block.contains('\u{2588}')
        );
    }
}
