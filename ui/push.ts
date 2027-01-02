// M7-009b6: notifications in the nsh app (client-api.md §5.8). The browser half (the service
// worker at /sw.js, Notification, PushManager, the token the worker reads from IndexedDB) lives in
// the page's host module, ui/web-host.js (nsh.json `web.host`), reached with `host.call("push.*")`.
// This half talks to the hub: it fetches the VAPID key, registers the browser's subscription and
// removes it again. Where nothing hosts the app (the terminal, desktop) or the host says push is not
// supported here, the app shows no notifications control at all. In the iPhone app Apple's push service
// takes the browser's place (ui/applePush.ts).
import { host, signal } from "nsh";
import { applePush, onApple } from "./applePush";
import { ApiError, hub, request, session } from "./hub";

export type Subscription = { endpoint: string; /** A browser's; an iPhone has none. */ keys?: { p256dh: string; auth: string } };
export type PushState = { supported: boolean; permission?: string; subscription?: Subscription | null };

export const push = signal<PushState>({ supported: false });
export const pushNote = signal("");

let vapidKey: string | null = null;
/** The last registration sent to the hub, settled or not. Turn off and Sign out wait for it before
 * they remove the subscription, so a renewal still on its way can't land after the removal and
 * leave the hub sending to a browser that turned notifications off. */
let registering: Promise<unknown> = Promise.resolve();
/** The session the last refresh was for: switching tabs re-renders the home screen, and the
 * subscription needs renewing once per sign-in, not on every tab. */
let refreshedFor: string | null = null;

function hosted(): boolean {
  if (onApple()) return true;
  try {
    return host.available();
  } catch {
    return false;
  }
}

async function call<T>(name: string, args: Record<string, unknown> = {}): Promise<T> {
  return (onApple() ? await applePush(name) : await host.call(name, { hub: hub(), ...args })) as T;
}

async function register(subscription: Subscription): Promise<void> {
  const sent = request("POST", "/v1/push/subscriptions", {
    body: { endpoint: subscription.endpoint, keys: subscription.keys },
  });
  registering = sent.catch(() => {});
  await sent;
}

async function key(): Promise<string> {
  if (onApple()) return "";
  if (!vapidKey) {
    // The spec names the field `key`; the hub answers `public_key`.
    const served = await request<{ public_key?: string; key?: string }>("GET", "/v1/push/vapid-public-key");
    vapidKey = served.public_key ?? served.key ?? null;
    if (!vapidKey) throw new Error("the hub sent no VAPID key");
  }
  return vapidKey;
}

/** On the home screen: asks the host where push stands, hands it the session (the service worker
 * answers Allow / Deny with it) and renews a subscription the browser already has. */
export async function refreshPush(): Promise<void> {
  const current = session();
  if (!hosted() || !current) {
    push.set({ supported: false });
    refreshedFor = null;
    return;
  }
  if (refreshedFor === current.token) return;
  refreshedFor = current.token;
  try {
    const state = await call<PushState>("push.state");
    push.set(state);
    if (!state.supported) return;
    await call("push.session", { token: current.token });
    if (state.permission === "granted") {
      if (state.subscription) await register(state.subscription);
      // Fetched ahead, so Enable reaches the permission prompt while the press still counts.
    } else if (state.permission !== "denied") {
      await key().catch(() => {});
    }
  } catch {
    push.set({ supported: false });
  }
}

/** The Enable notifications button: the permission prompt, the subscription, the hub. */
export async function enablePush(): Promise<void> {
  pushNote.set("");
  try {
    const applicationKey = await key();
    const state = await call<PushState>("push.enable", { key: applicationKey, token: session()?.token ?? null });
    push.set(state);
    if (state.permission !== "granted" || !state.subscription) {
      pushNote.set(
        state.permission === "denied"
          ? onApple() ? "Allow notifications in Settings, under Laelaps." : "Notifications are blocked for this site in the browser's settings."
          : "Notifications stay off.",
      );
      return;
    }
    await register(state.subscription);
    pushNote.set("Notifications are on.");
  } catch (error) {
    pushNote.set(
      error instanceof ApiError
        ? `Notifications were refused (${error.status}).`
        : "Could not turn on notifications. Try again.",
    );
  }
}

/** Drops this browser's subscription here and at the hub, and the token the worker holds. Sign out
 * calls it before the session goes; Turn off calls it with a note. */
export async function disablePush(note = ""): Promise<void> {
  if (!hosted()) return;
  try {
    await registering;
    const { endpoint } = await call<{ endpoint: string | null }>("push.disable");
    if (endpoint && session()) {
      await request("DELETE", "/v1/push/subscriptions", { body: { endpoint } }).catch(() => {});
    }
  } catch {
    // Nothing subscribed, or the host has no push.
  }
  push.set(note ? { ...push(), subscription: null } : { supported: false });
  pushNote.set(note);
  if (!note) refreshedFor = null;
}
