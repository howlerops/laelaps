import { expect, test } from "nsh/test";
import { pageHub } from "../hub";

test("the page's hub is the origin of an address under /app/", () => {
  expect(pageHub("https://hub.example.com/app/")).toBe("https://hub.example.com");
  expect(pageHub("https://hub.example.com/app")).toBe("https://hub.example.com");
  expect(pageHub("http://127.0.0.1:8787/app/?x=1")).toBe("http://127.0.0.1:8787");
  expect(pageHub("https://hub.example.com/app/#/thread")).toBe("https://hub.example.com");
});

test("any other address names no hub", () => {
  expect(pageHub(null)).toBe(null);
  expect(pageHub("")).toBe(null);
  expect(pageHub("http://127.0.0.1:5173/")).toBe(null);
  expect(pageHub("https://hub.example.com/apps/")).toBe(null);
  expect(pageHub("https://hub.example.com/pair?code=x")).toBe(null);
  expect(pageHub("sm://open")).toBe(null);
});
