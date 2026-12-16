// The returns from GitHub that the app takes (ui/github.ts), on the web and through its scheme.
import { expect, test } from "nsh/test";
import { challengeOf, githubReturn } from "../github";

test("the hub's return is the app's page under /app/ or a link of its scheme", () => {
  expect(githubReturn("https://hub.example.com/app/#/auth/github?code=oac_1&state=s1")?.get("code")).toBe("oac_1");
  expect(githubReturn("http://127.0.0.1:8787/app/#/auth/github?error=access_denied&state=s2")?.get("error")).toBe("access_denied");
  expect(githubReturn("dev.howlerops.spritemachine:/auth/github?code=oac_2&state=s3")?.get("state")).toBe("s3");
});

test("any other address is no return", () => {
  for (const other of [
    null,
    "",
    "https://hub.example.com/#/auth/github?code=x&state=y",
    "https://hub.example.com/app/#/thread",
    "https://hub.example.com/apps/#/auth/github?code=x&state=y",
    "dev.howlerops.spritemachine:/other?code=x",
    "evil.example:/auth/github?code=x&state=y",
  ]) {
    expect(githubReturn(other)).toBe(null);
  }
});

test("the challenge is the S256 of the verifier (RFC 7636 appendix B)", async () => {
  expect(await challengeOf("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")).toBe("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
});
