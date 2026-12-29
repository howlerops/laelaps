//! A failure that comes from the agent's sign-in (Dec 29): the person is asked to sign in again,
//! once, and the message is not sent again by itself. The words are ours, never the agent's:
//! its text can quote a token or an address, and is read by everyone in the conversation.

/// What the person reads when the agent's service refused its sign-in.
pub const SIGN_IN_REFUSED: &str = "the agent's sign-in was refused or has expired. Sign in again in this workspace, then send your message again.";

/// What the person reads when the workspace's sign-in is gone (the runner's own note says so).
pub const SIGN_IN_MISSING: &str = "the agent isn't signed in in this workspace. Sign in again here, then send your message again.";

/// Whether an agent's error says plainly that its sign-in was refused: an HTTP 401, an invalid
/// key, an expired or revoked token, or no credential at all. A bare "request failed" does not
/// count: that can as well be the network or the model's service.
pub fn looks_like_sign_in(error: &str) -> bool {
    let text = error.to_ascii_lowercase();
    let status_401 = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "401");
    status_401
        || [
            "unauthorized",
            "unauthenticated",
            "authentication failed",
            "invalid x-api-key",
            "invalid api key",
            "invalid_grant",
            "token has expired",
            "token expired",
            "expired token",
            "token was revoked",
            "token has been revoked",
            "not signed in",
            "no credentials",
            "no api key",
            "not logged in",
            "login required",
        ]
        .iter()
        .any(|needle| text.contains(needle))
}

/// The message a failed start or prompt ends its task with: for a refused sign-in,
/// `{context}{SIGN_IN_REFUSED}` with nothing of the agent's text; else `{context}{error}` as before.
pub fn prompt_failure(context: &str, error: &str) -> String {
    if looks_like_sign_in(error) {
        format!("{context}{SIGN_IN_REFUSED}")
    } else {
        format!("{context}{error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_sign_in_asks_to_sign_in_again_in_our_words_and_other_errors_stay_as_they_are() {
        for error in [
            "provider returned 401: {\"error\":\"invalid x-api-key\", \"key\":\"sk-ant-made-up\"}",
            "OAuth token has expired",
            "the token was revoked",
            "no credentials for provider anthropic: not signed in",
        ] {
            let said = prompt_failure("could not start the agent: ", error);
            assert_eq!(
                said,
                format!("could not start the agent: {SIGN_IN_REFUSED}")
            );
            assert!(!said.contains("sk-ant"), "{said}");
        }
        for other in [
            "the model answered 529: overloaded",
            "anthropic: request failed",
            "connection to 10.0.4.1:4013 closed",
        ] {
            assert_eq!(prompt_failure("", other), other);
        }
    }
}
