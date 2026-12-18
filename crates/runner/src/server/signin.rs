//! The phone's way in for `sm rc`: the hub's web address, printed as a terminal QR code and as a
//! URL, at start and again on every `SIGUSR1` (unix). The phone opens the app there and signs in
//! by email (a magic link to the one allowed address; the hub's `auth::email`). Nothing secret
//! is printed and the hub is not asked for anything.

use std::sync::Arc;

use anyhow::Result;
use tokio::task::JoinHandle;

use crate::login::Login;
use crate::login::flow::{normalize_hub, qr_text};

/// Where the address block is printed. The terminal in `sm`; tests collect it.
pub type Sink = Arc<dyn Fn(&str) + Send + Sync>;

/// The block printed for the hub's web address: the QR code, then the URL.
fn render(url: &str) -> String {
    let mut block =
        String::from("\nOn your phone, open Sprite Machine and sign in with your email:\n\n");
    if let Some(qr) = qr_text(url) {
        block.push_str(&qr);
        block.push_str("\n\n");
    }
    block.push_str(&format!("    {url}\n\n"));
    block
}

/// The HTTP base of the hub: the stored login may name the tunnel's `ws(s)` form.
pub(super) fn http_base(hub: &str) -> Result<String> {
    let hub = hub.trim();
    let hub = if let Some(rest) = hub.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = hub.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        hub.to_owned()
    };
    normalize_hub(&hub)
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

    #[test]
    fn the_block_has_the_qr_and_the_url() {
        let block = render("https://hub.example");
        assert!(block.contains("    https://hub.example\n"));
        assert!(
            block.contains('\u{2580}') || block.contains('\u{2584}') || block.contains('\u{2588}')
        );
    }
}
