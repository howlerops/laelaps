//! The agent's last stderr line (Dec 30): an agent that will not start, like Teumi with no
//! sign-in ("error: cannot start: anthropic: request failed"), says why only there. The line is
//! kept, masked and cut short, so a task that ends for it can say what the agent said. Others in
//! the conversation read it, so keys, tokens, addresses and links never go in.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};

/// The most characters of the line that are kept.
pub const LINE_LIMIT: usize = 200;

/// The agent's last non-empty stderr line, masked, shared with whoever reports its end.
#[derive(Debug, Clone, Default)]
pub struct StderrTail(Arc<Mutex<Tail>>);

#[derive(Debug, Default)]
struct Tail {
    last: Option<String>,
    /// The agent's stderr reached its end (the process exited).
    closed: bool,
}

impl StderrTail {
    /// The last line kept, masked; `None` before the agent wrote one.
    pub fn last(&self) -> Option<String> {
        self.lock().last.clone()
    }

    /// Waits up to `within` for the agent's stderr to end, so its last line is in.
    pub async fn settled(&self, within: Duration) {
        let deadline = tokio::time::Instant::now() + within;
        while !self.lock().closed && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Reads `stderr` to its end: each line is passed on to this process's stderr as it was
    /// (the logs had it before), and the last non-empty one is kept, masked.
    pub fn follow(&self, stderr: impl AsyncRead + Send + Unpin + 'static) {
        let tail = self.clone();
        {
            let mut inner = tail.lock();
            inner.closed = false;
        }
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut out = tokio::io::stderr();
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = out.write_all(format!("{line}\n").as_bytes()).await;
                if let Some(masked) = mask_line(&line) {
                    tail.lock().last = Some(masked);
                }
            }
            tail.lock().closed = true;
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Tail> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `line` fit to show others: control characters out, links, email and network addresses,
/// keys and tokens masked, cut at [`LINE_LIMIT`] characters. `None` when nothing is left.
pub fn mask_line(line: &str) -> Option<String> {
    let clean: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut words = Vec::new();
    let mut secret_next = false;
    for word in clean.split_whitespace() {
        if std::mem::take(&mut secret_next) {
            words.push("[secret]".to_owned());
            continue;
        }
        if word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic") {
            secret_next = true;
            words.push(word.to_owned());
            continue;
        }
        words.push(mask_word(word));
    }
    let joined = words.join(" ");
    let cut: String = joined.chars().take(LINE_LIMIT).collect();
    let cut = cut.trim().to_owned();
    (!cut.is_empty()).then_some(cut)
}

fn mask_word(word: &str) -> String {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric());
    if word.contains("://") || core.starts_with("www.") {
        return "[link]".to_owned();
    }
    if let Some((name, value)) = word.split_once('=') {
        let lower = name.to_ascii_lowercase();
        if ["key", "token", "secret", "password", "auth"]
            .iter()
            .any(|w| lower.contains(w))
            && !value.is_empty()
        {
            return format!("{name}=[secret]");
        }
    }
    if core.contains('@') && core.rsplit('@').next().is_some_and(|d| d.contains('.')) {
        return "[address]".to_owned();
    }
    if looks_like_ip(core) {
        return "[address]".to_owned();
    }
    if looks_like_secret(core) {
        return "[secret]".to_owned();
    }
    word.to_owned()
}

/// An IPv4 address, with or without a port, or an IPv6 one.
fn looks_like_ip(word: &str) -> bool {
    let host = word.rsplit_once(':').map_or(word, |(h, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            word
        }
    });
    let parts: Vec<&str> = host.split('.').collect();
    let v4 = parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit()));
    let v6 =
        word.matches(':').count() >= 2 && word.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    v4 || v6
}

/// A key or token: a known prefix, or a long run of letters and digits mixed together.
fn looks_like_secret(word: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "xox",
        "eyJ",
    ];
    if PREFIXES.iter().any(|p| word.starts_with(p)) && word.len() >= 8 {
        return true;
    }
    let tokenish = word
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+'));
    let digits = word.chars().filter(char::is_ascii_digit).count();
    let letters = word.chars().filter(char::is_ascii_alphabetic).count();
    tokenish
        && word.len() >= 20
        && digits >= 2
        && letters >= 2
        && crate::repo::pr::mixes_in_a_part(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teumis_own_line_comes_through_as_it_is() {
        assert_eq!(
            mask_line("error: cannot start: anthropic: request failed").as_deref(),
            Some("error: cannot start: anthropic: request failed")
        );
    }

    #[test]
    fn keys_tokens_addresses_and_links_are_masked() {
        let said = mask_line(
            "error: 401 from https://api.example.com/v1?key=abc key=sk-ant-made-up \
             Authorization: Bearer abc.def.ghi sk-ant-api03-madeupmadeup ghp_madeup1234 \
             eyJhbGciOiJIUzI1NiJ9 to ops@example.com via 10.0.4.1:4013 and fe80::1:2 \
             token AbCdEf0123456789XyZw1234",
        )
        .unwrap();
        for leak in [
            "https://",
            "api.example.com",
            "sk-ant",
            "abc.def.ghi",
            "ghp_",
            "eyJ",
            "ops@",
            "10.0.4.1",
            "fe80",
            "AbCdEf0123456789XyZw1234",
        ] {
            assert!(!said.contains(leak), "{leak} left in {said}");
        }
        assert!(
            said.starts_with("error: 401 from [link] key=[secret]"),
            "{said}"
        );
        assert!(said.contains("Bearer [secret]"), "{said}");
    }

    #[test]
    fn control_characters_go_and_the_line_is_cut_short() {
        let said = mask_line("\u{1b}[31mfailed\u{1b}[0m\tbadly\r").unwrap();
        assert!(!said.chars().any(char::is_control), "{said:?}");
        let long = format!("failed {}", "word ".repeat(100));
        assert_eq!(mask_line(&long).unwrap().chars().count(), LINE_LIMIT);
        assert_eq!(mask_line("   \u{7}  "), None);
    }

    /// Dec 30: a branch or file named with words and a number stays; a key is still cut.
    #[test]
    fn names_made_of_words_and_numbers_stay() {
        let said =
            mask_line("error: no branch laelaps-no-such-branch-1798647708 on origin").unwrap();
        assert_eq!(
            said,
            "error: no branch laelaps-no-such-branch-1798647708 on origin"
        );
        let said = mask_line("error: token aB3dE5fG7hJ9kL1mN3pQ5 refused").unwrap();
        assert!(!said.contains("aB3dE5fG7hJ9kL1mN3pQ5"), "{said}");
    }
}
