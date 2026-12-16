import { expect, open, test } from "nsh/test";

test("asks for the hub address first and keeps it", async () => {
  const app = await open("../App.tsx", { storage: {} });
  await app.waitFor("text:Connect to your hub");
  await app.type("id:hub", "not a url");
  await app.press("id:hub-save");
  await app.waitFor("text:Enter the hub's address, like https://hub.example.com");
  await app.clear("id:hub");
  await app.type("id:hub", "https://hub.example.com/");
  await app.press("id:hub-save");
  await app.waitFor("text:Hub: https://hub.example.com");
  await app.waitFor("text:Sign in with a device code");
});

test("a pasted text that is no sign-in link is refused without a request", async () => {
  const app = await open("../App.tsx", { storage: { "sm.hub": "https://hub.example.com" } });
  await app.press("id:link");
  await app.type("id:link-code", "hello world");
  await app.press("id:redeem");
  await app.waitFor("text:That is not a sign-in link.");
});

test("a stored session opens the inbox", async () => {
  const stored = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
  const app = await open("../App.tsx", { storage: { "sm.hub": "http://127.0.0.1:9", "sm.session": stored } });
  await app.waitFor("text:Ada · Lab");
  await app.waitFor("text:Could not reach the hub. Retrying…");
  expect((await app.texts()).includes("Sign out")).toBe(true);
});
