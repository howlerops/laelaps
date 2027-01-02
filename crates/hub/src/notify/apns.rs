//! Pushes to the iPhone app, through Apple's push service (APPS-006).
//!
//! A device's address is kept as `apns://production/<token>`, or `apns://sandbox/<token>` for a build
//! that was not handed out by Apple. The hub signs in to Apple with the push key of the Apple developer
//! account (the Worker secrets `APNS_KEY`, `APNS_KEY_ID` and `APNS_TEAM_ID`); without them nothing is
//! sent. What the person sees is the same generic title as in a browser, and never what an agent wrote.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_json::json;

use super::job::{Notification, TTL_SECS, Urgency};
use super::provider::{
    Delivery, HttpSender, PushProvider, PushRequest, Subscription, classify_status,
};
use super::webpush::b64_encode;

/// The iPhone app's id, which its pushes are for.
pub const TOPIC: &str = "dev.howlerops.laelaps";
/// Apple takes a sign-in for an hour, and refuses one that changes more often than every 20 minutes:
/// it is the same one for this long, whichever Worker makes it.
const SIGN_IN_SECS: u64 = 30 * 60;

/// The push key of the Apple developer account.
pub struct ApnsKey {
    key: SigningKey,
    key_id: String,
    team_id: String,
}

impl fmt::Debug for ApnsKey {
    // The private key never appears in a log line or a panic message.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApnsKey").finish_non_exhaustive()
    }
}

impl ApnsKey {
    /// From the `.p8` file's text as Apple gives it, and the two ids beside it. `None` when it is
    /// not such a key.
    pub fn new(p8: &str, key_id: &str, team_id: &str) -> Option<Self> {
        let body: String = p8
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect();
        let der = STANDARD.decode(body).ok()?;
        // The 32 bytes of the key follow the version and the length in its `ECPrivateKey`.
        const BEFORE: [u8; 5] = [0x02, 0x01, 0x01, 0x04, 0x20];
        let at = der.windows(BEFORE.len()).position(|w| w == BEFORE)? + BEFORE.len();
        let key = SigningKey::from_slice(der.get(at..at + 32)?).ok()?;
        let id = |text: &str| {
            let text = text.trim();
            (!text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric()))
                .then(|| text.to_owned())
        };
        Some(Self {
            key,
            key_id: id(key_id)?,
            team_id: id(team_id)?,
        })
    }

    fn authorization(&self, now_secs: u64) -> String {
        let since = now_secs - now_secs % SIGN_IN_SECS;
        let header = json!({ "alg": "ES256", "kid": self.key_id }).to_string();
        let claims = json!({ "iss": self.team_id, "iat": since }).to_string();
        let said = format!(
            "{}.{}",
            b64_encode(header.as_bytes()),
            b64_encode(claims.as_bytes())
        );
        let signature: Signature = self.key.sign(said.as_bytes());
        format!("bearer {said}.{}", b64_encode(&signature.to_bytes()))
    }
}

/// Apple's address for a stored one; `None` when it is not one of ours.
fn url_of(endpoint: &str) -> Option<String> {
    let (host, token) = endpoint.strip_prefix("apns://")?.split_once('/')?;
    let host = match host {
        "production" => "api.push.apple.com",
        "sandbox" => "api.sandbox.push.apple.com",
        _ => return None,
    };
    let fits = (64..=200).contains(&token.len())
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    fits.then(|| format!("https://{host}/3/device/{token}"))
}

/// Whether `endpoint` is an iPhone's address, as [`url_of`] reads it.
pub fn is_device(endpoint: &str) -> bool {
    url_of(endpoint).is_some()
}

/// Apple Push Notification service.
pub struct Apns<H> {
    pub http: H,
    pub key: Option<ApnsKey>,
}

impl<H: HttpSender> PushProvider for Apns<H> {
    async fn send(
        &self,
        subscription: &Subscription,
        notification: &Notification,
        now_secs: u64,
    ) -> Delivery {
        let Some(key) = &self.key else {
            return Delivery::NotConfigured;
        };
        let Some(url) = url_of(&subscription.endpoint) else {
            return Delivery::Failed("not a device's address".to_owned());
        };
        let mut body = notification.payload();
        // Apple's own part. The rest is for the app, which opens the task.
        body["aps"] = json!({
            "alert": { "title": body["title"] },
            "sound": "default",
            "thread-id": notification.job.thread_id,
        });
        let urgent = notification.urgency() == Urgency::High;
        let request = PushRequest {
            url,
            headers: vec![
                ("Authorization".to_owned(), key.authorization(now_secs)),
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("apns-topic".to_owned(), TOPIC.to_owned()),
                ("apns-push-type".to_owned(), "alert".to_owned()),
                (
                    "apns-priority".to_owned(),
                    if urgent { "10" } else { "5" }.to_owned(),
                ),
                (
                    "apns-expiration".to_owned(),
                    (now_secs + u64::from(TTL_SECS)).to_string(),
                ),
                // A newer one of the same task takes the place of the last.
                ("apns-collapse-id".to_owned(), notification.topic()),
            ],
            body: body.to_string().into_bytes(),
        };
        match self.http.post(request).await {
            Ok(status) => classify_status(status),
            Err(error) => Delivery::Retry(error),
        }
    }
}
