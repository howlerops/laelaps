// Made by `nsh test`: runs the tests of App.test.tsx.
import "../../App.test.tsx";
import { performanceNow, run } from "nsh/test/runner";
{
  const system = globalThis.performance;
  const now = () => performanceNow() ?? system.now();
  globalThis.performance = Object.create(system, { now: { value: now, enumerable: true } });
}
run();
