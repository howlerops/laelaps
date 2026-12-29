// One question on its own, as Focused shows it, for focused.test.tsx. The app never opens it.
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { defaultSettings } from "../config/defaults";
import { applySettings } from "../config/ui";
import { Approval, detailOf, OWN_COPY } from "../screens/Approval";
import type { Item } from "../transcript";

const options = [
  { option_id: "allow", name: "Allow" },
  { option_id: "reject", name: "Deny" },
] as never;
const detail = (command: string, where: string) => detailOf({ kind: "interrupt", key: "i", interruptKind: "approval" } as unknown as Item, { kind: "tool", key: "t", toolKind: "execute", args: { command } } as unknown as Item, where);

function Alone() {
  applySettings({ ...defaultSettings, view: "focused" });
  return (
    <View class="gap-4 p-4">
      <Approval threadId="th" interruptId="copy" title="run" options={options} detail={detail("pnpm test", OWN_COPY)} />
      <Approval threadId="th" interruptId="mine" title="run" options={options} detail={detail("pnpm build", "on laptop")} />
      <Approval threadId="th" interruptId="danger" title="run" options={options} detail={detail("rm -rf dist", OWN_COPY)} />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
