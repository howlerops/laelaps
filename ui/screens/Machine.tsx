// A machine (standard §7 Machines): its header (letter tile, name, presence) with "Add a computer"
// (a secondary pill that opens Approve a computer), its sessions in state order, and what it runs.
// On wide screens the sidebar's machine sections lead here; on phones the home's Machines list.

import { Text, View } from "nsh";
import { Button, LetterTile, ListGroup, ListRow, Note, PaneBody, PaneHeader, StatusDot } from "../components";
import { layout, settings } from "../config/ui";
import { age, groupThreads, machinePresence, rowTime, STATUS, statusLine, threadStatus } from "../status";
import { go, loaded, machineName, machineOf, threads, titleOf } from "../store";

function Fact(props: { label: string; value: string }) {
  return (
    <View class="ml-4 min-h-11 flex-row items-center gap-3 border-t border-border py-2 pr-4 first:border-t-0">
      <Text class="w-24 text-meta text-muted-foreground">{props.label}</Text>
      <Text class="flex-1 text-body text-foreground">{props.value}</Text>
    </View>
  );
}

/** "Local", "Sandbox": the hub's kind in sentence case. */
const kindOf = (kind: string | undefined) => (kind ? kind[0].toUpperCase() + kind.slice(1) : "Computer");

export function Machine(props: { id: string }) {
  const machine = () => machineOf(props.id);
  const presence = () => machinePresence(machine());
  const sessions = () => groupThreads(threads().filter((t) => t.machine_id === props.id)).flatMap((g) => g.threads);
  const since = () => {
    const at = age(machine()?.presence?.since);
    return at ? ` · ${at === "now" ? "just now" : `${at} ago`}` : "";
  };
  return (
    <View testID={`machine-page-${props.id}`} class="flex-1">
      <PaneHeader
        title={machine() ? machineName(props.id) : (loaded() ? "Unknown machine" : "Loading…")}
        subtitle={`${presence().label}${since()}`}
        badge={<StatusDot testID={`machine-presence-${props.id}`} status={presence().status} label={presence().label} />}
        onBack={() => go({ name: "home" })}
        actions={<Button testID="machine-add-device" size="sm" label="Add a computer" onPress={() => go({ name: "device", code: "" })} />}
      />
      <PaneBody measure="list">
        <View class="flex-row items-center gap-3 px-4">
          <LetterTile name={machine() ? machineName(props.id) : "?"} size="lg" dim={!presence().online} />
          <Note class="flex-1">{presence().online ? "Connected. Sessions here run on this computer." : "Not connected. Its sessions wait until it is back."}</Note>
        </View>
        <ListGroup label="Sessions" count={sessions().length} testID="machine-sessions">
          <If when={sessions().length === 0}>
            <View class="px-4 py-3">
              <Note>No sessions on this computer yet.</Note>
            </View>
          </If>
          <Each of={sessions()} key={(t) => t.thread_id}>
            {(t) => {
              const status = () => threadStatus(t());
              return (
                <ListRow
                  testID={`machine-session-${t().thread_id}`}
                  row={{
                    title: titleOf(t()),
                    subtitle: [statusLine(t()), t().workspace].filter(Boolean).join(" · "),
                    age: rowTime(t().updated_at, settings().times),
                    status: status(),
                    statusLabel: STATUS[status()].label,
                    pill: STATUS[status()].pill,
                  }}
                  fields={layout().machine.row}
                  onPress={() => go({ name: "thread", id: t().thread_id })}
                />
              );
            }}
          </Each>
        </ListGroup>
        <ListGroup label="About">
          <Fact label="Status" value={presence().label} />
          <Fact label="Agents" value={machine()?.capabilities?.harnesses?.join(", ") || "None reported"} />
          <Fact label="Kind" value={kindOf(machine()?.kind)} />
        </ListGroup>
      </PaneBody>
    </View>
  );
}
