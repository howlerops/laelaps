// What the iPhone app answers ui/push.ts (ui/applePush.ts, APPS-006), where no system push is there.
import { expect, test } from "nsh/test";
import { applePush } from "../applePush";

test("without Apple's push service there is nothing to turn on", async () => {
  expect(await applePush("push.state")).toEqual({ supported: false });
  expect(await applePush("push.enable")).toEqual({ supported: false });
  expect(await applePush("push.disable")).toEqual({ endpoint: null });
});
