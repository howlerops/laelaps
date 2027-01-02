import { open, test } from "nsh/test";
import { askHub } from "./askhub";

test("asks for the hub address first and keeps it", async () => {
  const app = await open("../App.tsx", { storage: {} });
  await askHub(app);
  await app.type("id:hub", "not a url");
  await app.press("id:hub-save");
  await app.waitFor("text:Enter the hub's address, like https://hub.example.com");
  await app.clear("id:hub");
  await app.type("id:hub", "https://hub.example.com/");
  await app.press("id:hub-save");
  await app.waitFor("text:Hub: hub.example.com");
  await app.waitFor("text:Email me a link");
  await app.waitFor("text:Sign in to Laelaps");
});

test("an entry that is no email address is refused without a request", async () => {
  const app = await open("../App.tsx", { storage: { "sm.hub": "https://hub.example.com" } });
  await app.type("id:email", "hello world");
  await app.press("id:email-send");
  await app.waitFor("text:Enter your email address.");
  await app.waitFor("id:signin-sent", { state: "gone", timeout: 1000 });
});

test("an unreachable hub says so and stays on the email screen", async () => {
  const app = await open("../App.tsx", { storage: { "sm.hub": "http://127.0.0.1:9" } });
  await app.type("id:email", "you@example.com");
  await app.press("id:email-send");
  await app.waitFor("text:Can't reach Laelaps. Check your connection and try again.", { timeout: 15000 });
  await app.waitFor("id:email");
});

test("a stored session opens the home, with sign out in the account menu", async () => {
  const stored = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
  const app = await open("../App.tsx", { storage: { "sm.hub": "http://127.0.0.1:9", "sm.session": stored } });
  await app.waitUntil(() => app.accessibility("id:account")?.label === "Account: Ada");
  await app.waitFor("text:Can't reach Laelaps right now. Trying again");
  await app.press("id:account");
  await app.waitFor("id:signout");
});
