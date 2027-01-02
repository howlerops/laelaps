// The app's first page asks for the hub's address; on a Mac and a phone it goes to ours, and asks once
// somebody presses Change.
import type { open } from "nsh/test";

export async function askHub(app: Awaited<ReturnType<typeof open>>): Promise<void> {
  await app.waitUntil(() => app.shows("id:hub") || app.shows("id:hub-change"));
  if (app.shows("id:hub-change")) await app.press("id:hub-change");
  await app.waitFor("text:Connect to your hub");
}
