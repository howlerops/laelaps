// The returns from GitHub that the app takes and what a failure says (ui/github.ts, M2-003i).
import { expect, test } from "nsh/test";
import { challengeOf, GithubError, githubFailure, githubOffNote, githubReturn } from "../github";

test("the hub's return is the app's page at /", () => {
  expect(githubReturn("https://hub.example.com/#/auth/github?code=oac_1&state=s1")?.get("code")).toBe("oac_1");
  expect(githubReturn("http://127.0.0.1:8787/#/auth/github?error=access_denied&state=s2")?.get("error")).toBe("access_denied");
  expect(githubReturn("https://hub.example.com/#/auth/github?code=oac_2&state=s3&intent=link")?.get("intent")).toBe("link");
});

test("any other address is no return", () => {
  for (const other of [
    null,
    "",
    "https://hub.example.com/app/#/auth/github?code=x&state=y",
    "https://hub.example.com/#/thread",
    "https://hub.example.com/apps/#/auth/github?code=x&state=y",
    "dev.howlerops.laelaps:/auth/github?code=x&state=y",
  ]) {
    expect(githubReturn(other)).toBe(null);
  }
});

test("the challenge is the S256 of the verifier (RFC 7636 appendix B)", async () => {
  expect(await challengeOf("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")).toBe("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
});

test("a refused account asks which one was invited, and points to email sign-in and linking", () => {
  expect(githubFailure(new GithubError("access_denied"))).toContain("which GitHub account they invited");
  expect(githubFailure(new GithubError("access_denied"))).toContain("link GitHub in Settings");
  expect(githubFailure(new GithubError("state"))).toContain("Try again");
  expect(githubFailure(new Error("offline"))).toContain("Can't reach Laelaps");
});

test("where GitHub is off, the sign-in page says why", () => {
  expect(githubOffNote({ email: true, github: true })).toBe("");
  expect(githubOffNote({ email: true, github: false, github_off: "not_configured" })).toBe("GitHub sign-in is not set up on this hub.");
  expect(githubOffNote({ email: true, github: false, github_off: "other_address", github_url: "https://laelaps.example.com" })).toBe("GitHub sign-in is on laelaps.example.com.");
  expect(githubOffNote({ email: true, github: false, github_off: "secret_blank" })).toBe("GitHub sign-in is set up on this hub, but its client ID or secret was saved empty.");
  expect(githubOffNote({ email: true, github: false, github_off: "unreachable" })).toBe("Could not check for GitHub sign-in. Reload to try again.");
  expect(githubOffNote({ email: true, github: false })).toBe("");
});
