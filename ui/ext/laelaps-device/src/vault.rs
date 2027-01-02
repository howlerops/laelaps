//! A few short secrets in the system's Keychain: the sign-in, which other apps and a copy of the
//! app's folder then do not hold.

use nsh_core::prelude::*;

/// The app's own entries in the Keychain.
#[module]
pub struct Vault;

#[module]
impl Vault {
    /// Whether this device has one.
    pub fn available() -> bool {
        cfg!(target_vendor = "apple")
    }

    /// What is kept under `name`, or `null`.
    pub async fn get(name: String) -> Result<Option<String>, String> {
        work(move || system::get(&name)).await
    }

    /// Keeps `value` under `name`, in place of what was there.
    pub async fn set(name: String, value: String) -> Result<(), String> {
        work(move || system::set(&name, &value)).await
    }

    /// Nothing is kept under `name` any more.
    pub async fn remove(name: String) -> Result<(), String> {
        work(move || system::remove(&name)).await
    }
}

/// The Keychain may ask the person, so never on the thread that draws.
async fn work<T: Send + 'static>(
    ask: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    blocking(ask).await.map_err(|error| error.to_string())?
}

#[cfg(target_vendor = "apple")]
mod system {
    use security_framework::base::Error;
    use security_framework::passwords as keychain;

    /// What the Keychain lists them under.
    const SERVICE: &str = "dev.howlerops.laelaps";
    /// `errSecItemNotFound`.
    const NOTHING: i32 = -25300;

    fn said(error: Error) -> String {
        error.to_string()
    }

    pub(super) fn get(name: &str) -> Result<Option<String>, String> {
        match keychain::get_generic_password(SERVICE, name) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|e| e.to_string()),
            Err(error) if error.code() == NOTHING => Ok(None),
            Err(error) => Err(said(error)),
        }
    }

    pub(super) fn set(name: &str, value: &str) -> Result<(), String> {
        keychain::set_generic_password(SERVICE, name, value.as_bytes()).map_err(said)
    }

    pub(super) fn remove(name: &str) -> Result<(), String> {
        match keychain::delete_generic_password(SERVICE, name) {
            Err(error) if error.code() != NOTHING => Err(said(error)),
            _ => Ok(()),
        }
    }
}

#[cfg(not(target_vendor = "apple"))]
mod system {
    pub(super) fn get(_name: &str) -> Result<Option<String>, String> {
        Err("none".to_owned())
    }
    pub(super) fn set(_name: &str, _value: &str) -> Result<(), String> {
        Err("none".to_owned())
    }
    pub(super) fn remove(_name: &str) -> Result<(), String> {
        Err("none".to_owned())
    }
}
