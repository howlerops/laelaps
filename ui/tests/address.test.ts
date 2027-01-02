import { expect, test } from "nsh/test";
import { addressTarget, signinToken } from "../address";

const TOKEN = `sml_${"0123456789abcdef".repeat(4)}`;

test("a sign-in link names its token, from the fragment", () => {
  expect(addressTarget(`https://hub.example.com/signin#token=${TOKEN}`)).toEqual({ kind: "signin", token: TOKEN });
  expect(addressTarget(`https://hub.example.com/signin/#token=${TOKEN}`)).toEqual({ kind: "signin", token: TOKEN });
  // A malformed or missing token still names the sign-in address, so the app clears it.
  expect(addressTarget("https://hub.example.com/signin#token=sml_short")).toEqual({ kind: "signin", token: null });
  expect(addressTarget("https://hub.example.com/signin")).toEqual({ kind: "signin", token: null });
  expect(addressTarget(`https://hub.example.com/elsewhere#token=${TOKEN}`)).toBe(null);
});

test("a pasted link or token", () => {
  expect(signinToken(`  https://hub.example.com/signin#token=${TOKEN}  `)).toBe(TOKEN);
  expect(signinToken(TOKEN)).toBe(TOKEN);
  expect(signinToken(`https://hub.example.com/signin?token=${TOKEN}`)).toBe(TOKEN);
  expect(signinToken("hello world")).toBe(null);
  expect(signinToken(`${TOKEN.toUpperCase()}`)).toBe(null);
});

test("the computer approval page, a thread and the members page", () => {
  expect(addressTarget("https://hub.example.com/device?user_code=ABCD-EFGH")).toEqual({ kind: "device", code: "ABCD-EFGH" });
  expect(addressTarget("https://hub.example.com/device")).toEqual({ kind: "device", code: "" });
  expect(addressTarget("https://hub.example.com/device?user_code=%3Cb%3E")).toEqual({ kind: "device", code: "" });
  expect(addressTarget("https://hub.example.com/#/t/thr_01ABC")).toEqual({ kind: "thread", id: "thr_01ABC" });
  expect(addressTarget("http://127.0.0.1:8787/#/t/thr%2E1")).toEqual({ kind: "thread", id: "thr.1" });
  expect(addressTarget("https://hub.example.com/#/members")).toEqual({ kind: "members" });
});

test("anything else names no screen", () => {
  expect(addressTarget(null)).toBe(null);
  expect(addressTarget("https://hub.example.com/")).toBe(null);
  expect(addressTarget("https://hub.example.com/#/t/")).toBe(null);
  expect(addressTarget("https://hub.example.com/#/t/a%2Fb")).toBe(null);
  expect(addressTarget("https://hub.example.com/#/t/%E0%A4%A")).toBe(null);
  expect(addressTarget("https://hub.example.com/elsewhere#/t/thr_1")).toBe(null);
  expect(addressTarget("https://hub.example.com/pair?code=abcdefgh")).toBe(null);
  expect(addressTarget(`dev.howlerops.spritemachine:/signin#token=${TOKEN}`)).toBe(null);
  expect(addressTarget("javascript:alert(1)")).toBe(null);
});

test("the hub's return from GitHub names its parameters, nothing else", () => {
  expect(addressTarget("https://hub.example.com/#/auth/github?code=oac_1&state=s1")).toEqual({ kind: "github", params: "code=oac_1&state=s1" });
  expect(addressTarget("http://127.0.0.1:8787/#/auth/github?error=access_denied&state=s2")).toEqual({ kind: "github", params: "error=access_denied&state=s2" });
  expect(addressTarget("https://hub.example.com/elsewhere#/auth/github?code=x&state=y")).toBe(null);
  expect(addressTarget("https://hub.example.com/#/auth/githubx?code=x")).toBe(null);
});

test("the app's own address brings GitHub's answer, and nothing else", () => {
  expect(addressTarget("dev.howlerops.laelaps://auth/github?code=oac_1&state=s1")).toEqual({ kind: "github", params: "code=oac_1&state=s1" });
  for (const other of [`dev.howlerops.laelaps://signin#token=${TOKEN}`, "dev.howlerops.laelaps://device?user_code=ABCD-EFGH", "dev.howlerops.laelaps://auth/github/x?code=1", "dev.howlerops.spritemachine://auth/github?code=1"]) {
    expect(addressTarget(other)).toBe(null);
  }
});
