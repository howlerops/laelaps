//! Who sent this: an HMAC-SHA256 with a key that only the hub and the reader hold. It covers what
//! the message is for, when it was signed and its exact bytes. The comparison is constant-time.

use hmac::{Hmac, Mac};
use sha2::Sha256;

pub const TIME_HEADER: &str = "x-talks-time";
pub const SIGNATURE_HEADER: &str = "x-talks-signature";

/// The shortest key accepted.
pub const SHORTEST_KEY: usize = 32;

/// How far apart the two clocks may be, and how long a signed message can be used.
pub const FRESH_SECONDS: u64 = 300;

/// What a message is for. A report can't be sent back as a job, nor a job as a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Job,
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("not signed with this key")]
    Signature,
    #[error("signed too long ago, or in the future")]
    Time,
}

#[derive(Clone)]
pub struct Key(Vec<u8>);

impl Key {
    /// `None` when `secret` is too short to be a key.
    pub fn new(secret: &str) -> Option<Self> {
        (secret.len() >= SHORTEST_KEY).then(|| Self(secret.as_bytes().to_vec()))
    }

    fn mac(&self, purpose: Purpose, seconds: u64, body: &[u8]) -> Hmac<Sha256> {
        let purpose = match purpose {
            Purpose::Job => "talks-job-v1",
            Purpose::Report => "talks-report-v1",
        };
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.0)
            .unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
        mac.update(format!("{purpose}\n{seconds}\n").as_bytes());
        mac.update(body);
        mac
    }

    /// The signature, in hex, of `body` at `seconds` (Unix time).
    pub fn sign(&self, purpose: Purpose, seconds: u64, body: &[u8]) -> String {
        let bytes = self.mac(purpose, seconds, body).finalize().into_bytes();
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Checks a message's two headers against its body, at `now` (Unix time).
    pub fn check(
        &self,
        purpose: Purpose,
        time: &str,
        signature: &str,
        body: &[u8],
        now: u64,
    ) -> Result<(), Refused> {
        let seconds: u64 = time.parse().map_err(|_| Refused::Time)?;
        let signature = unhex(signature).ok_or(Refused::Signature)?;
        self.mac(purpose, seconds, body)
            .verify_slice(&signature)
            .map_err(|_| Refused::Signature)?;
        if seconds.abs_diff(now) > FRESH_SECONDS {
            return Err(Refused::Time);
        }
        Ok(())
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| char::from(b).to_digit(16);
    let pairs = text.as_bytes().chunks(2);
    pairs
        .map(|pair| match pair {
            &[high, low] => u8::try_from(digit(high)? * 16 + digit(low)?).ok(),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const SECRET: &str = "an example key, 32 bytes or more";

    #[test]
    fn a_signature_is_for_one_message_one_purpose_and_one_time() {
        let key = Key::new(SECRET).unwrap();
        let signature = key.sign(Purpose::Job, 1_000, b"body");
        let check = |purpose, time: &str, signature: &str, body: &[u8], now| {
            key.check(purpose, time, signature, body, now)
        };
        assert_eq!(
            check(Purpose::Job, "1000", &signature, b"body", 1_300),
            Ok(())
        );
        assert_eq!(
            check(Purpose::Job, "1000", &signature, b"body", 700),
            Ok(())
        );
        for (purpose, time, body, now, refused) in [
            (Purpose::Job, "1000", &b"body"[..], 1_301, Refused::Time),
            (Purpose::Job, "1000", b"body", 699, Refused::Time),
            (Purpose::Job, "1001", b"body", 1_000, Refused::Signature),
            (Purpose::Job, "", b"body", 1_000, Refused::Time),
            (Purpose::Job, "1000", b"Body", 1_000, Refused::Signature),
            (Purpose::Report, "1000", b"body", 1_000, Refused::Signature),
        ] {
            assert_eq!(check(purpose, time, &signature, body, now), Err(refused));
        }
        for wrong in [
            "",
            "zz",
            "abc",
            &signature[..62],
            &signature.replace('a', "b"),
        ] {
            assert_eq!(
                check(Purpose::Job, "1000", wrong, b"body", 1_000),
                Err(Refused::Signature)
            );
        }
        let other = Key::new("another key, also 32 bytes or more").unwrap();
        assert_eq!(
            other.check(Purpose::Job, "1000", &signature, b"body", 1_000),
            Err(Refused::Signature)
        );
        assert!(Key::new("too short").is_none());
    }

    /// The hub signs in another crate. README.md gives this example for it to test against.
    #[test]
    fn the_example_in_the_readme() {
        let key = Key::new(SECRET).unwrap();
        let signature = key.sign(Purpose::Job, 1_798_000_000, br#"{"id":"t1"}"#);
        assert!(
            include_str!("../README.md").contains(&signature),
            "{signature}"
        );
    }
}
