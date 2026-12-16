import { expect, test } from "nsh/test";
import { addressTarget } from "../address";

test("a sign-in link names its code", () => {
  expect(addressTarget("https://hub.example.com/pair?code=abcDEF12_-")).toEqual({ kind: "link", code: "abcDEF12_-" });
  expect(addressTarget("https://hub.example.com/pair/?code=abcdefgh&x=1")).toEqual({ kind: "link", code: "abcdefgh" });
  expect(addressTarget("https://hub.example.com/pair?code=short")).toBe(null);
  expect(addressTarget("https://hub.example.com/pair?code=has%20space1")).toBe(null);
  expect(addressTarget("https://hub.example.com/pair")).toBe(null);
});

test("the device page, a thread and the members page", () => {
  expect(addressTarget("https://hub.example.com/pair/device?user_code=ABCD-EFGH")).toEqual({ kind: "device" });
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
  expect(addressTarget("https://hub.example.com/#/auth/github?code=x&state=y")).toBe(null);
  expect(addressTarget("dev.howlerops.spritemachine:/pair?code=abcdefgh")).toBe(null);
  expect(addressTarget("javascript:alert(1)")).toBe(null);
});
