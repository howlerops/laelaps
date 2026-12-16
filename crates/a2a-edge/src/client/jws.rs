//! Agent Card signatures (A2A §8.4): each entry of a card's `signatures` is a detached JWS
//! (`protected`, `signature`, optional unprotected `header`) over the card without `signatures`
//! in its RFC 8785 (JCS) form. The signing input is `protected || "." || base64url(JCS(card))`.
//!
//! The key comes from the JWKS at the protected header's `jku`, which must be on the card's own
//! origin (scheme, host and port), or from `{origin}/.well-known/jwks.json` when there is no
//! `jku`; it is fetched through the same guard as the card. The protected header must name a
//! `kid`, and the JWKS key with that `kid` is the one used. A key id seen before is pinned by the
//! caller: a later card has to verify with that `kid`, or it is refused. Only the protected
//! header is trusted, `crit` is refused, and ES256, EdDSA (Ed25519) and RS256 (2048-bit keys or
//! larger) are verified; any other `alg` does not verify.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value};

use super::registry::{Limits, Net, RegistryError, Target, UrlPolicy, check_url, get_checked};

/// The JWKS path under a card's origin when the header has no `jku`.
pub const WELL_KNOWN_JWKS: &str = "/.well-known/jwks.json";

/// The signature that verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub kid: String,
    pub alg: String,
    /// The JWKS URL the key came from.
    pub jku: String,
}

// ---- RFC 8785 --------------------------------------------------------------------------------

/// The JSON Canonicalization Scheme form of `value` (RFC 8785): no whitespace, object members
/// sorted by their UTF-16 code units, strings with the minimal escapes, numbers as ECMAScript
/// prints them.
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&es_number(number)),
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(members) => {
            let mut keys: Vec<(Vec<u16>, &String)> = members
                .keys()
                .map(|key| (key.encode_utf16().collect(), key))
                .collect();
            keys.sort();
            out.push('{');
            for (i, (_, key)) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_canonical(&members[key.as_str()], out);
            }
            out.push('}');
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A number as ECMAScript's `Number.prototype.toString` prints it (RFC 8785 §3.2.2.3).
/// It is only as exact as the parsed `f64`: builds that verify cards turn on serde_json's
/// `float_roundtrip` (the A2A Worker does), or a long fraction can be off by one unit.
fn es_number(number: &serde_json::Number) -> String {
    const SAFE: u64 = 1 << 53;
    if let Some(n) = number.as_u64()
        && n <= SAFE
    {
        return n.to_string();
    }
    if let Some(n) = number.as_i64()
        && n.unsigned_abs() <= SAFE
    {
        return n.to_string();
    }
    let x = number.as_f64().unwrap_or(0.0);
    if x == 0.0 {
        return "0".into();
    }
    let magnitude = x.abs();
    if (1e-6..1e21).contains(&magnitude) {
        // Shortest round-trip digits, positional: what ECMAScript prints in this range.
        return format!("{x}");
    }
    let exponent = format!("{x:e}");
    match exponent.split_once('e') {
        Some((mantissa, power)) if !power.starts_with('-') => format!("{mantissa}e+{power}"),
        _ => exponent,
    }
}

// ---- verification ----------------------------------------------------------------------------

fn decode(field: &str, text: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .map_err(|_| format!("{field} is not base64url"))
}

fn key_bytes(jwk: &Map<String, Value>, member: &str) -> Result<Vec<u8>, String> {
    let text = jwk
        .get(member)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("the key has no {member}"))?;
    decode(member, text)
}

/// Verifies `signature` over `input` with `jwk` for `alg`.
pub fn verify_with_jwk(
    alg: &str,
    jwk: &Map<String, Value>,
    input: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let kty = jwk.get("kty").and_then(Value::as_str).unwrap_or_default();
    let crv = jwk.get("crv").and_then(Value::as_str).unwrap_or_default();
    match alg {
        "ES256" => {
            use p256::ecdsa::signature::Verifier;
            if kty != "EC" || crv != "P-256" {
                return Err(format!("ES256 needs an EC P-256 key, not {kty} {crv}"));
            }
            let x = key_bytes(jwk, "x")?;
            let y = key_bytes(jwk, "y")?;
            if x.len() != 32 || y.len() != 32 {
                return Err("a P-256 coordinate is not 32 bytes".into());
            }
            let point = p256::EncodedPoint::from_affine_coordinates(
                p256::FieldBytes::from_slice(&x),
                p256::FieldBytes::from_slice(&y),
                false,
            );
            let key = p256::ecdsa::VerifyingKey::from_encoded_point(&point)
                .map_err(|_| "the P-256 key is not on the curve".to_owned())?;
            let signature = p256::ecdsa::Signature::from_slice(signature)
                .map_err(|_| "an ES256 signature is 64 bytes (r || s)".to_owned())?;
            key.verify(input, &signature)
                .map_err(|_| "the ES256 signature does not match".to_owned())
        }
        "EdDSA" | "Ed25519" => {
            if kty != "OKP" || crv != "Ed25519" {
                return Err(format!("EdDSA needs an OKP Ed25519 key, not {kty} {crv}"));
            }
            let x: [u8; 32] = key_bytes(jwk, "x")?
                .try_into()
                .map_err(|_| "an Ed25519 key is 32 bytes".to_owned())?;
            let key = ed25519_dalek::VerifyingKey::from_bytes(&x)
                .map_err(|_| "the Ed25519 key is not valid".to_owned())?;
            let signature = ed25519_dalek::Signature::from_slice(signature)
                .map_err(|_| "an Ed25519 signature is 64 bytes".to_owned())?;
            key.verify_strict(input, &signature)
                .map_err(|_| "the EdDSA signature does not match".to_owned())
        }
        "RS256" => {
            use rsa::signature::Verifier;
            if kty != "RSA" {
                return Err(format!("RS256 needs an RSA key, not {kty}"));
            }
            let n = rsa::BigUint::from_bytes_be(&key_bytes(jwk, "n")?);
            let e = rsa::BigUint::from_bytes_be(&key_bytes(jwk, "e")?);
            if n.bits() < 2048 {
                return Err("an RSA key under 2048 bits".into());
            }
            let key = rsa::RsaPublicKey::new(n, e)
                .map_err(|error| format!("the RSA key is not valid: {error}"))?;
            let key = rsa::pkcs1v15::VerifyingKey::<sha2::Sha256>::new(key);
            let signature = rsa::pkcs1v15::Signature::try_from(signature)
                .map_err(|_| "the RS256 signature is not valid".to_owned())?;
            key.verify(input, &signature)
                .map_err(|_| "the RS256 signature does not match".to_owned())
        }
        other => Err(format!(
            "alg {other} is not supported (ES256, EdDSA, RS256)"
        )),
    }
}

/// One entry of `signatures`, read: its protected header's `alg`, `kid` and `jku` (made
/// absolute), the bytes it signs and the signature.
struct Entry {
    alg: String,
    kid: String,
    jku: String,
    input: Vec<u8>,
    signature: Vec<u8>,
}

fn read_entry(entry: &Value, payload_b64: &str, card: &Target) -> Result<Entry, String> {
    let protected = entry
        .get("protected")
        .and_then(Value::as_str)
        .ok_or("a signature has no protected header")?;
    let signature = entry
        .get("signature")
        .and_then(Value::as_str)
        .ok_or("a signature has no signature")?;
    let header: Map<String, Value> = serde_json::from_slice(&decode("protected", protected)?)
        .map_err(|_| "the protected header is not a JSON object".to_owned())?;
    if header.contains_key("crit") {
        return Err("the protected header has crit".into());
    }
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .ok_or("the protected header has no alg")?;
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .filter(|kid| !kid.is_empty())
        .ok_or("the protected header has no kid")?;
    let origin = card.origin();
    let jku = match header.get("jku") {
        None => format!("{origin}{WELL_KNOWN_JWKS}"),
        Some(Value::String(jku)) => {
            let absolute = card
                .url
                .join(jku)
                .map_err(|_| format!("jku {jku} is not a URL"))?;
            if absolute.origin().ascii_serialization() != origin {
                return Err(format!(
                    "jku {absolute} is not on the card's origin {origin}"
                ));
            }
            absolute.to_string()
        }
        Some(_) => return Err("jku is not a string".into()),
    };
    Ok(Entry {
        alg: alg.to_owned(),
        kid: kid.to_owned(),
        jku,
        input: format!("{protected}.{payload_b64}").into_bytes(),
        signature: decode("signature", signature)?,
    })
}

/// The key with `kid` in the JWKS at `jku`.
async fn jwk_for(
    net: &impl Net,
    jku: &str,
    kid: &str,
    policy: &UrlPolicy,
    limits: &Limits,
) -> Result<Map<String, Value>, String> {
    check_url(jku, policy).map_err(|error| error.to_string())?;
    let (_, response) = get_checked(net, jku, &[("accept", "application/json")], policy, limits)
        .await
        .map_err(|error| format!("JWKS {jku}: {error}"))?;
    if response.status != 200 {
        return Err(format!("JWKS {jku}: HTTP {}", response.status));
    }
    let set: Value =
        serde_json::from_slice(&response.body).map_err(|_| format!("JWKS {jku} is not JSON"))?;
    let keys = set
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("JWKS {jku} has no keys"))?;
    keys.iter()
        .filter_map(Value::as_object)
        .find(|key| key.get("kid").and_then(Value::as_str) == Some(kid))
        .cloned()
        .ok_or_else(|| format!("JWKS {jku} has no key {kid}"))
}

/// Verifies a fetched card's signatures. `Ok(None)` is an unsigned card (refused with
/// [`RegistryError::Unsigned`] when a key is pinned); `Ok(Some(_))` is the first signature that
/// verifies (with the pinned `kid`, when there is one).
pub async fn verify_card(
    net: &impl Net,
    card: &Value,
    card_target: &Target,
    pinned_kid: Option<&str>,
    policy: &UrlPolicy,
    limits: &Limits,
) -> Result<Option<Verified>, RegistryError> {
    let entries = match card.get("signatures") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(entries)) => entries.clone(),
        Some(_) => {
            return Err(RegistryError::BadSignature(
                "signatures is not a list".into(),
            ));
        }
    };
    if entries.is_empty() {
        return match pinned_kid {
            Some(_) => Err(RegistryError::Unsigned),
            None => Ok(None),
        };
    }
    let mut payload = card.clone();
    if let Some(members) = payload.as_object_mut() {
        members.remove("signatures");
    }
    let payload_b64 = URL_SAFE_NO_PAD.encode(canonical(&payload));
    let mut kids = Vec::new();
    let mut last = String::from("no signature verifies");
    for entry in &entries {
        let entry = match read_entry(entry, &payload_b64, card_target) {
            Ok(entry) => entry,
            Err(why) => {
                last = why;
                continue;
            }
        };
        kids.push(entry.kid.clone());
        if pinned_kid.is_some_and(|pinned| pinned != entry.kid) {
            continue;
        }
        let jwk = match jwk_for(net, &entry.jku, &entry.kid, policy, limits).await {
            Ok(jwk) => jwk,
            Err(why) => {
                last = why;
                continue;
            }
        };
        if let Some(alg) = jwk.get("alg").and_then(Value::as_str)
            && alg != entry.alg
        {
            last = format!(
                "key {} is for {alg}, the header says {}",
                entry.kid, entry.alg
            );
            continue;
        }
        if jwk
            .get("use")
            .and_then(Value::as_str)
            .is_some_and(|usage| usage != "sig")
        {
            last = format!("key {} is not a signing key", entry.kid);
            continue;
        }
        match verify_with_jwk(&entry.alg, &jwk, &entry.input, &entry.signature) {
            Ok(()) => {
                return Ok(Some(Verified {
                    kid: entry.kid,
                    alg: entry.alg,
                    jku: entry.jku,
                }));
            }
            Err(why) => last = why,
        }
    }
    if let Some(pinned) = pinned_kid
        && !kids.iter().any(|kid| kid == pinned)
    {
        return Err(RegistryError::KidChanged {
            pinned: pinned.to_owned(),
            got: kids,
        });
    }
    Err(RegistryError::BadSignature(last))
}
