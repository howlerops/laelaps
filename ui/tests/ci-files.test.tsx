// M1A-017e: Settings > Repositories, each repository's CI-file switch. On by default; owners and
// admins turn it off or on; the page says a CI file can read the repository's saved keys, and
// which owners' GitHub App lacks the Workflows permission.
import { expect, open, test } from "nsh/test";
import { ciFilesOn, missingLine, readRepoSettings } from "../screens/Repos";

const HUB = "https://hub.test";
const session = (role: string) => JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role });
const repo = (full: string) => ({ repo: full, account_login: "ada", private: true, default_branch: "main", push: true });
const repoList = { accounts: [], installations: [], repos: [repo("acme/app"), repo("acme/lib")], install_url: null, master_key: true, truncated: false };
const settings = (canChange: boolean) => ({
  ci_files_default: true,
  ci_files_off: ["acme/lib", "gone/old"],
  app_missing: [{ owner: "acme", permission: "workflows", seen_at_ms: 1 }],
  can_change: canChange,
});
type Req = { method: string; url: string; body?: string | null };

test("the settings answer is read with anything malformed left out", () => {
  const read = readRepoSettings({ ci_files_off: ["acme/lib", 3, "no slash", "A/B"], app_missing: [{ owner: "acme", permission: "workflows" }, { owner: "x", permission: "checks" }, { owner: "../x", permission: "workflows" }], can_change: "yes" });
  expect(read).toEqual({ off: ["acme/lib"], missing: ["acme"], canChange: false });
  expect(ciFilesOn(read, "Acme/App")).toBe(true);
  expect(ciFilesOn(read, "Acme/Lib")).toBe(false);
  expect(missingLine([])).toBe("");
  expect(missingLine(["acme", "other"])).toContain("on acme and other doesn't have the Workflows permission");
});

test("Repositories: every repo is on unless turned off, and an owner turns one back on", async () => {
  const app = await open("../App.tsx", {
    storage: { "sm.hub": HUB, "sm.session": session("owner") },
    network: {
      [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
      [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
      [`GET ${HUB}/v1/github/repos`]: { body: repoList },
      [`GET ${HUB}/v1/github/repo-settings`]: { body: settings(true) },
      [`PUT ${HUB}/v1/github/repo-settings/acme/lib`]: { body: { repo: "acme/lib", ci_files: true } },
    },
    width: 1440,
    height: 900,
  });
  await app.press("id:settings");
  await app.press("id:settings-repos");
  await app.waitFor("id:repo-acme/app");
  await app.waitFor("id:repo-gone/old");
  expect(app.texts().some((t) => t.includes("saved keys in reach"))).toBe(true);
  expect(app.texts().some((t) => t.includes("on acme doesn't have the Workflows permission"))).toBe(true);
  expect(app.texts()).toContain("Agents may change CI files");
  expect(app.texts()).toContain("Agents can't change CI files");
  await app.press("id:ci-files-acme/lib");
  await app.waitUntil(() => (app.requests() as Req[]).some((r) => r.method === "PUT"));
  const put = (app.requests() as Req[]).find((r) => r.method === "PUT");
  expect(put?.url).toBe(`${HUB}/v1/github/repo-settings/acme/lib`);
  expect(JSON.parse(put?.body ?? "{}")).toEqual({ ci_files: true });
});

test("Repositories: a member sees the switches but can't change them", async () => {
  const app = await open("../App.tsx", {
    storage: { "sm.hub": HUB, "sm.session": session("member") },
    network: {
      [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
      [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
      [`GET ${HUB}/v1/github/repos`]: { body: repoList },
      [`GET ${HUB}/v1/github/repo-settings`]: { body: settings(false) },
    },
    width: 1440,
    height: 900,
  });
  await app.press("id:settings");
  await app.press("id:settings-repos");
  await app.waitFor("id:repo-acme/app");
  await app.waitFor("text:Only Laelaps owners and admins can change these switches.");
  // The switch is drawn disabled: a press is refused by the test driver itself, and no change is sent.
  let refused = "";
  try {
    await app.press("id:ci-files-acme/app");
  } catch (error) {
    refused = String(error);
  }
  expect(refused).toContain("disabled");
  expect((app.requests() as Req[]).some((r) => r.method === "PUT")).toBe(false);
});
