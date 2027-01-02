// Where the sign-in is kept: the Keychain in the Mac and iPhone apps, the page's own storage elsewhere.
// One an earlier version kept in the app's folder moves over the first time it is read.

import { Storage } from "nsh";
import { Vault } from "laelaps-device";

export async function readSecret(name: string): Promise<string | null> {
  if (!Vault.available()) return Storage.getItem(name);
  const old = await Storage.getItem(name);
  if (old !== null) {
    // A Keychain that refuses leaves it where it is: nobody is signed out over it.
    try {
      await Vault.set(name, old);
      await Storage.removeItem(name);
    } catch {
      // Tried again at the next start.
    }
    return old;
  }
  return Vault.get(name).catch(() => null);
}

export async function keepSecret(name: string, value: string): Promise<void> {
  if (!Vault.available()) return Storage.setItem(name, value);
  try {
    await Vault.set(name, value);
    await Storage.removeItem(name);
  } catch {
    await Storage.setItem(name, value);
  }
}

export async function dropSecret(name: string): Promise<void> {
  await Storage.removeItem(name);
  if (Vault.available()) await Vault.remove(name).catch(() => {});
}
