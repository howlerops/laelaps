//! M2-002 native tests of the envelope encryption behind per-org credentials
//! (`hub::secrets::envelope`): a value opens only with its row and a configured master key, a
//! changed byte does not open, and a master key rotation re-wraps without touching the value.

use hub::secrets::envelope::{EnvelopeError, Keyring, MasterKey, open, rewrap, row_aad, seal};

fn key(byte: u8) -> MasterKey {
    MasterKey::from_bytes([byte; 32])
}

fn ring(current: u8, previous: Option<u8>) -> Keyring {
    Keyring {
        current: key(current),
        previous: previous.map(key),
    }
}

#[test]
fn a_value_opens_only_with_its_row_and_its_key() {
    let keys = ring(1, None);
    let aad = row_aad("org_a", "github", 1);
    let sealed = seal(&keys, &aad, b"ghp_secretvalue0123456789").expect("seal");
    assert_eq!(sealed.key_id, keys.current.id());
    assert!(!sealed.ciphertext.contains("secretvalue"));
    assert!(!sealed.wrapped_key.contains("secretvalue"));
    assert_eq!(
        open(&keys, &aad, &sealed).expect("open"),
        b"ghp_secretvalue0123456789"
    );

    // The same value twice: different data keys and nonces, so different bytes.
    let again = seal(&keys, &aad, b"ghp_secretvalue0123456789").expect("seal");
    assert_ne!(again.ciphertext, sealed.ciphertext);
    assert_ne!(again.wrapped_key, sealed.wrapped_key);

    // Another org, name or version: the bytes do not open.
    for other in [
        row_aad("org_b", "github", 1),
        row_aad("org_a", "gitlab", 1),
        row_aad("org_a", "github", 2),
    ] {
        assert_eq!(open(&keys, &other, &sealed), Err(EnvelopeError::Corrupt));
    }
    // Another master key with the row's key id is still the wrong key.
    let mut forged = ring(2, None);
    forged.current = MasterKey::from_bytes([2; 32]);
    assert!(matches!(
        open(&forged, &aad, &sealed),
        Err(EnvelopeError::UnknownKeyId(_))
    ));
    // A changed byte does not open.
    let mut tampered = sealed.clone();
    let mut chars: Vec<char> = tampered.ciphertext.chars().collect();
    let last = chars.len() - 3;
    chars[last] = if chars[last] == 'A' { 'B' } else { 'A' };
    tampered.ciphertext = chars.into_iter().collect();
    assert_eq!(open(&keys, &aad, &tampered), Err(EnvelopeError::Corrupt));
}

#[test]
fn a_rotation_rewraps_the_data_key_and_keeps_the_value() {
    let old = ring(1, None);
    let aad = row_aad("org_a", "deploy", 3);
    let sealed = seal(&old, &aad, b"cloudflare-token").expect("seal");

    let rotating = ring(9, Some(1));
    assert_eq!(
        open(&rotating, &aad, &sealed).expect("old row opens"),
        b"cloudflare-token"
    );
    let rewrapped = rewrap(&rotating, &aad, &sealed)
        .expect("rewrap")
        .expect("a new wrap");
    assert_eq!(rewrapped.key_id, rotating.current.id());
    assert_eq!(
        rewrapped.ciphertext, sealed.ciphertext,
        "the value is not re-encrypted"
    );
    assert_eq!(rewrap(&rotating, &aad, &rewrapped).expect("rewrap"), None);

    // Once the old key is gone, only the rewrapped row opens.
    let after = ring(9, None);
    assert_eq!(
        open(&after, &aad, &rewrapped).expect("open"),
        b"cloudflare-token"
    );
    assert!(matches!(
        open(&after, &aad, &sealed),
        Err(EnvelopeError::UnknownKeyId(_))
    ));
}

#[test]
fn master_keys_parse_from_base64_or_hex_and_refuse_anything_else() {
    let hex = "00".repeat(32);
    let base64 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    assert_eq!(
        MasterKey::parse(&hex).expect("hex").id(),
        MasterKey::parse(base64).expect("base64").id()
    );
    for bad in ["", "short", &"00".repeat(31), "AAAA"] {
        assert_eq!(
            MasterKey::parse(bad).map(|_| ()),
            Err(EnvelopeError::BadMasterKey)
        );
    }
    // The id is not the key: 16 hex digits of its digest.
    let id = MasterKey::parse(&hex).expect("hex").id().to_owned();
    assert_eq!(id.len(), 16);
    assert!(!hex.contains(&id));
}
