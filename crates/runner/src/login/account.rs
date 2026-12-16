//! `sm logout` and `sm status`: what the stored login says, never the credential itself.

use std::io::Write;
use std::time::Duration;

use anyhow::Result;

use super::store::CredentialStore;

/// How long `sm logout` waits for the hub before it wipes anyway.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(10);

/// `sm logout`: revokes this machine at the hub with its own credential
/// (`DELETE /v1/devices/self`), then forgets the credential in every store (keychain and file).
/// When the hub cannot be reached or refuses, the credential is wiped anyway and the person is
/// told that an admin of the org has to revoke the machine there.
pub async fn logout(store: &CredentialStore, out: &mut impl Write) -> Result<()> {
    let Some(login) = store.load().unwrap_or(None) else {
        store.wipe()?;
        writeln!(out, "not logged in: nothing to remove")?;
        return Ok(());
    };
    let revoked = revoke(&login.hub, &login.credential).await;
    store.wipe()?;
    match revoked {
        Ok(()) => writeln!(
            out,
            "logged out: revoked machine {} at {} and removed its credential",
            login.machine_id, login.hub
        )?,
        Err(reason) => writeln!(
            out,
            "logged out: removed the credential for machine {} ({}), but {reason}. \
             An admin of the org has to revoke the machine at the hub.",
            login.machine_id, login.hub
        )?,
    }
    Ok(())
}

/// `DELETE /v1/devices/self` with the machine's own credential. A `401` means the hub no longer
/// knows the credential (already revoked), which is what logout wants. The error is a sentence
/// for the person, never the credential.
async fn revoke(hub: &str, credential: &str) -> std::result::Result<(), String> {
    let http = reqwest::Client::builder()
        .timeout(REVOKE_TIMEOUT)
        .build()
        .map_err(|_| "the HTTP client could not start".to_owned())?;
    let response = http
        .delete(format!("{}/v1/devices/self", hub.trim_end_matches('/')))
        .bearer_auth(credential)
        .send()
        .await
        .map_err(|_| "the hub could not be reached".to_owned())?;
    let status = response.status();
    if status.is_success() || status == reqwest::StatusCode::UNAUTHORIZED {
        Ok(())
    } else {
        Err(format!(
            "the hub refused to revoke the machine (HTTP {})",
            status.as_u16()
        ))
    }
}

/// `sm status`: the hub, the machine id, and whether a credential is stored. The credential is
/// never printed.
pub fn status(store: &CredentialStore, out: &mut impl Write) -> Result<()> {
    match store.load()? {
        Some(login) => {
            writeln!(out, "hub:        {}", login.hub)?;
            writeln!(out, "machine:    {}", login.machine_id)?;
            writeln!(out, "credential: present")?;
        }
        None => writeln!(out, "credential: none (run `sm login --hub <url>`)")?,
    }
    Ok(())
}
