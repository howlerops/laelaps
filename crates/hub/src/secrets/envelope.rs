//! Envelope encryption of per-org credentials (M2-002, docs/ops/secrets.md).
//!
//! Each stored value gets its own random 256-bit data key. The value is sealed with the data
//! key (AES-256-GCM); the data key is sealed with the master key (AES-256-GCM). Both use a fresh
//! 96-bit nonce, stored in front of the ciphertext. The value's seal binds the row it belongs
//! to (`org_id`, `name`, `version`) as associated data, so a ciphertext copied to another row
//! does not open. The master key never reaches D1; a row records only the master key's id (the
//! first 16 hex digits of its SHA-256), so a rotation can tell which rows still need the old
//! key.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use crate::auth::token::hex;

/// The length of a master key and of a data key.
pub const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;

/// Why a seal or an open failed. Never carries key or value bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeError {
    /// The master key is not 32 bytes of base64 (or 64 hex digits).
    BadMasterKey,
    /// The row names a master key that is not configured.
    UnknownKeyId(String),
    /// The stored bytes are not ours, or were changed, or belong to another row.
    Corrupt,
    /// No randomness for a key or a nonce.
    NoRandomness,
}

impl std::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadMasterKey => write!(f, "MASTER_KEY must be 32 bytes, base64 or hex"),
            Self::UnknownKeyId(id) => write!(f, "no configured master key has id {id}"),
            Self::Corrupt => write!(f, "the stored secret does not decrypt"),
            Self::NoRandomness => write!(f, "no randomness available"),
        }
    }
}

/// One master key and its id.
#[derive(Clone)]
pub struct MasterKey {
    id: String,
    key: [u8; KEY_BYTES],
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MasterKey {
    /// Parses a configured key: 32 bytes as standard base64, or as 64 hex digits.
    pub fn parse(text: &str) -> Result<Self, EnvelopeError> {
        let text = text.trim();
        let bytes = if text.len() == KEY_BYTES * 2 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
            (0..KEY_BYTES)
                .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16))
                .collect::<Result<Vec<u8>, _>>()
                .map_err(|_| EnvelopeError::BadMasterKey)?
        } else {
            STANDARD
                .decode(text)
                .map_err(|_| EnvelopeError::BadMasterKey)?
        };
        let key: [u8; KEY_BYTES] = bytes.try_into().map_err(|_| EnvelopeError::BadMasterKey)?;
        Ok(Self::from_bytes(key))
    }

    pub fn from_bytes(key: [u8; KEY_BYTES]) -> Self {
        let digest = Sha256::digest(key);
        Self {
            id: hex(&digest[..8]),
            key,
        }
    }

    /// The id stored with each row this key wraps.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// The configured master keys: the current one seals; the previous one (during a rotation)
/// still opens the rows it sealed.
#[derive(Debug, Clone)]
pub struct Keyring {
    pub current: MasterKey,
    pub previous: Option<MasterKey>,
}

impl Keyring {
    fn by_id(&self, id: &str) -> Result<&MasterKey, EnvelopeError> {
        if self.current.id == id {
            return Ok(&self.current);
        }
        match &self.previous {
            Some(previous) if previous.id == id => Ok(previous),
            _ => Err(EnvelopeError::UnknownKeyId(id.to_owned())),
        }
    }
}

/// What a row stores: base64 of `nonce || ciphertext` for the data key and for the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub key_id: String,
    pub wrapped_key: String,
    pub ciphertext: String,
}

/// The associated data of a value: the row it belongs to.
pub fn row_aad(org_id: &str, name: &str, version: i64) -> Vec<u8> {
    format!("sm-org-secret/v1\0{org_id}\0{name}\0{version}").into_bytes()
}

fn random<const N: usize>() -> Result<[u8; N], EnvelopeError> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).map_err(|_| EnvelopeError::NoRandomness)?;
    Ok(bytes)
}

fn seal_with(key: &[u8; KEY_BYTES], plaintext: &[u8], aad: &[u8]) -> Result<String, EnvelopeError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| EnvelopeError::BadMasterKey)?;
    let nonce = random::<NONCE_BYTES>()?;
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| EnvelopeError::Corrupt)?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&sealed);
    Ok(STANDARD.encode(out))
}

fn open_with(key: &[u8; KEY_BYTES], stored: &str, aad: &[u8]) -> Result<Vec<u8>, EnvelopeError> {
    let bytes = STANDARD
        .decode(stored)
        .map_err(|_| EnvelopeError::Corrupt)?;
    if bytes.len() <= NONCE_BYTES {
        return Err(EnvelopeError::Corrupt);
    }
    let (nonce, sealed) = bytes.split_at(NONCE_BYTES);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| EnvelopeError::BadMasterKey)?;
    cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: sealed, aad })
        .map_err(|_| EnvelopeError::Corrupt)
}

/// The associated data of a wrapped data key: the master key's id and the row.
fn key_aad(key_id: &str, row: &[u8]) -> Vec<u8> {
    let mut aad = format!("sm-data-key/v1\0{key_id}\0").into_bytes();
    aad.extend_from_slice(row);
    aad
}

/// Seals `value` for the row `aad` (see [`row_aad`]) under a new data key.
pub fn seal(keys: &Keyring, aad: &[u8], value: &[u8]) -> Result<Sealed, EnvelopeError> {
    let data_key = random::<KEY_BYTES>()?;
    let ciphertext = seal_with(&data_key, value, aad)?;
    let key_id = keys.current.id.clone();
    let wrapped_key = seal_with(&keys.current.key, &data_key, &key_aad(&key_id, aad))?;
    Ok(Sealed {
        key_id,
        wrapped_key,
        ciphertext,
    })
}

/// Opens a row sealed by [`seal`] (with the current key or, during a rotation, the previous).
pub fn open(keys: &Keyring, aad: &[u8], sealed: &Sealed) -> Result<Vec<u8>, EnvelopeError> {
    let master = keys.by_id(&sealed.key_id)?;
    let data_key = open_with(
        &master.key,
        &sealed.wrapped_key,
        &key_aad(&sealed.key_id, aad),
    )?;
    let data_key: [u8; KEY_BYTES] = data_key.try_into().map_err(|_| EnvelopeError::Corrupt)?;
    open_with(&data_key, &sealed.ciphertext, aad)
}

/// Re-wraps a row's data key under the current master key (a master key rotation). The value's
/// ciphertext does not change. `None` when the row already uses the current key.
pub fn rewrap(
    keys: &Keyring,
    aad: &[u8],
    sealed: &Sealed,
) -> Result<Option<Sealed>, EnvelopeError> {
    if sealed.key_id == keys.current.id {
        return Ok(None);
    }
    let master = keys.by_id(&sealed.key_id)?;
    let data_key = open_with(
        &master.key,
        &sealed.wrapped_key,
        &key_aad(&sealed.key_id, aad),
    )?;
    let key_id = keys.current.id.clone();
    let wrapped_key = seal_with(&keys.current.key, &data_key, &key_aad(&key_id, aad))?;
    Ok(Some(Sealed {
        key_id,
        wrapped_key,
        ciphertext: sealed.ciphertext.clone(),
    }))
}
