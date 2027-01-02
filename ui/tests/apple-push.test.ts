// What the iPhone app answers ui/push.ts (ui/applePush.ts, APPS-006), where no system push is there.
import { Storage } from "nsh";
import { expect, test } from "nsh/test";
import { applePush } from "../applePush";

test("without Apple's push service there is nothing to turn on", async () => {
  expect(await applePush("push.state")).toEqual({ supported: false });
  expect(await applePush("push.enable")).toEqual({ supported: false });
  expect(await applePush("push.disable")).toEqual({ endpoint: null });
});

test("turning it off names the phone's address at the hub, also in a run that never registered, and once", async () => {
  await Storage.setItem("laelaps.push.address", "apns://production/0a1b");
  expect(await applePush("push.disable")).toEqual({ endpoint: "apns://production/0a1b" });
  expect(await applePush("push.disable")).toEqual({ endpoint: null });
});
