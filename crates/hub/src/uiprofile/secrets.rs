//! "No secrets in the profile" (docs/ux/standard.md §11.5): strings shaped like tokens or keys.
//!
//! The schemas have no field for a secret, so a value that looks like one is a mistake (a
//! prompt or an `sm` argument with a token pasted in). The check is a shape test, not a proof:
//! it errs toward refusing, and the error says what it matched so the person can reword it.

/// Why `text` looks like a secret, or `None`.
pub fn looks_secret(text: &str) -> Option<&'static str> {
    if text.contains("-----BEGIN") || text.contains("PRIVATE KEY") {
        return Some("a private key");
    }
    let lower = text.to_ascii_lowercase();
    if let Some(at) = lower.find("bearer ") {
        let after = text[at + "bearer ".len()..].trim_start();
        if after
            .split_whitespace()
            .next()
            .is_some_and(|t| t.len() >= 8)
        {
            return Some("a bearer token");
        }
    }
    text.split(|c: char| c.is_whitespace() || "\"'`(),;:=<>[]{}".contains(c))
        .find_map(token_kind)
}

fn token_kind(token: &str) -> Option<&'static str> {
    if token.len() < 16 {
        return None;
    }
    if sprite_machine_token(token) {
        return Some("a Laelaps token");
    }
    const VENDOR: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "sk-",
        "sk_live_",
        "rk_live_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxs-",
        "AKIA",
        "ASIA",
        "AIza",
        "npm_",
        "hf_",
        "ko_mcp_",
    ];
    if VENDOR.iter().any(|prefix| token.starts_with(prefix)) {
        return Some("an API key or token");
    }
    if token.starts_with("eyJ") && token.matches('.').count() == 2 {
        return Some("a JSON Web Token");
    }
    if longest_hex_run(token) >= 32 {
        return Some("a long hex string (a key or a hash)");
    }
    if base64_blob(token) {
        return Some("a long base64 string (a key or a token)");
    }
    None
}

/// `s` + 1–3 letters (+ an optional digit) + `_` or `.` + a long body: the hub's own secrets
/// (`smt_`, `sml_`, `smp_`, `sma_`, `smm_`, `sst_`, `sdc_`, `smt1.`), and `rt_` resume tokens.
fn sprite_machine_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    let body_from = |start: usize| {
        let body = &token[start..];
        // Random bodies have digits; snake_case words (`src_files_here`) do not.
        body.len() >= 12
            && body.bytes().filter(u8::is_ascii_digit).count() >= 3
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    if let Some(rest) = token.strip_prefix("rt_") {
        return !rest.is_empty() && body_from(3);
    }
    if bytes.first() != Some(&b's') {
        return false;
    }
    let letters = bytes[1..]
        .iter()
        .take_while(|b| b.is_ascii_lowercase())
        .count();
    if !(1..=3).contains(&letters) {
        return false;
    }
    let mut at = 1 + letters;
    if bytes.get(at).is_some_and(u8::is_ascii_digit) {
        at += 1;
    }
    matches!(bytes.get(at), Some(b'_' | b'.')) && body_from(at + 1)
}

fn longest_hex_run(token: &str) -> usize {
    let mut best = 0;
    let mut run = 0;
    for byte in token.bytes() {
        if byte.is_ascii_hexdigit() {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

/// 40 or more base64 (or base64url) characters with upper and lower case letters and digits, not
/// a path.
fn base64_blob(token: &str) -> bool {
    token.len() >= 40
        && !token.starts_with(['/', '~', '.'])
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'))
        && token.bytes().any(|b| b.is_ascii_uppercase())
        && token.bytes().any(|b| b.is_ascii_lowercase())
        && token.bytes().filter(u8::is_ascii_digit).count() >= 2
}
