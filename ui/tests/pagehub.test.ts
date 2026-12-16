import { expect, test } from "nsh/test";
import { isHub, pageOrigin } from "../hub";

test("the page's origin is the hub candidate, at any path", () => {
  expect(pageOrigin("https://hub.example.com/")).toBe("https://hub.example.com");
  expect(pageOrigin("https://hub.example.com")).toBe("https://hub.example.com");
  expect(pageOrigin("http://127.0.0.1:8787/?x=1")).toBe("http://127.0.0.1:8787");
  expect(pageOrigin("https://hub.example.com/#/t/thr_1")).toBe("https://hub.example.com");
  expect(pageOrigin("https://hub.example.com/pair?code=x")).toBe("https://hub.example.com");
});

test("any other address names no origin", () => {
  expect(pageOrigin(null)).toBe(null);
  expect(pageOrigin("")).toBe(null);
  expect(pageOrigin("sm://open")).toBe(null);
  expect(pageOrigin("dev.howlerops.spritemachine:/auth/github")).toBe(null);
  expect(pageOrigin("file:///index.html")).toBe(null);
});

test("an origin whose /healthz names no hub is not one", async () => {
  // The dev server (this page's own origin under --target web) answers no hub, and a closed port
  // answers nothing.
  expect(await isHub("http://127.0.0.1:9")).toBe(false);
});
