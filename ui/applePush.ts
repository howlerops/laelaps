// Notifications in the iPhone app, through Apple's push service (APPS-006): the same calls as the browser's
// half in ui/web-host.js (`push.state`, `push.enable`, `push.disable`), for ui/push.ts. The hub sends them
// (crates/hub/src/notify/apns.rs), also while the app is closed.

import { host, Notifications, platform, Storage } from "nsh";
import { Push } from "nsh-extra";

/** Off by the person's own choice, though the system allows them. */
const OFF = "laelaps.push.off";
/** This phone's address at the hub, kept: the system tells it again only once it has a connection, and
 * signing out has to take it back at the hub before that too. */
const ADDRESS = "laelaps.push.address";
/** The iPhone app, which no page hosts. */
export function onApple(): boolean {
  if (platform.os !== "ios") return false;
  try {
    return !host.available();
  } catch {
    return true;
  }
}

const addressOf = (token: string) => ({ endpoint: `apns://production/${token.toLowerCase()}` });
/** The system's word for it, as the browser's half says it. */
const permission = async () => {
  const now = await Notifications.permission();
  return now === "granted" || now === "denied" ? now : "default";
};
/** Offline the answer comes once there is a connection: nobody waits for that. */
const registered = () =>
  Promise.race([
    Push.register().then(async (got) => {
      const address = addressOf(got.token);
      await Storage.setItem(ADDRESS, address.endpoint);
      return address;
    }),
    new Promise<null>((done) => setTimeout(() => done(null), 15_000)),
  ]);

export async function applePush(name: string): Promise<unknown> {
  if (name === "push.state" || name === "push.enable") {
    if (!(await Push.available())) return { supported: false };
    if (name === "push.enable") {
      await Notifications.requestPermission();
      await Storage.removeItem(OFF);
    }
    const allowed = await permission();
    const wanted = allowed === "granted" && (await Storage.getItem(OFF)) === null;
    return { supported: true, permission: allowed, subscription: wanted ? await registered() : null };
  }
  if (name === "push.disable") {
    await Storage.setItem(OFF, "yes");
    const endpoint = await Storage.getItem(ADDRESS);
    await Storage.removeItem(ADDRESS);
    return { endpoint };
  }
  return null;
}

/** A notification that was pressed opens its task, also the one that opened the app. */
export const onApplePress = (open: (thread: string) => void): (() => void) =>
  Push.on("press", ({ payload }) => {
    const thread = payload && typeof payload === "object" ? (payload as { thread_id?: unknown }).thread_id : null;
    if (typeof thread === "string" && /^[A-Za-z0-9_.-]{1,128}$/.test(thread)) open(thread);
  });
