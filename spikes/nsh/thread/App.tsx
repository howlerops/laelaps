import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { apply, initial, type Incoming } from "./thread";

// The hub base URL and thread come from the environment, so the same build points at the mock
// hub in the spike's test and at a real hub later.
const hub = process.env.SM_HUB_WS ?? "ws://127.0.0.1:8789";
const threadId = process.env.SM_THREAD ?? "th_1";

function App() {
  const state = signal(initial);
  const socket = new WebSocket(`${hub}/threads/${threadId}/subscribe?after=0`);
  socket.onmessage = (e: { data: string }) => {
    state.update((s) => apply(s, JSON.parse(e.data) as Incoming));
  };
  socket.onclose = (e: { code: number }) =>
    state.update((s) => ({ ...s, connection: "closed", closeCode: e.code }));

  return (
    <View style={{ flex: 1, padding: 16, gap: 8 }}>
      <Text style={{ fontWeight: "bold" }}>Thread {threadId}</Text>
      <Text>{`Connection: ${state().connection}`}</Text>
      {state().closeCode ? <Text>{`Closed with code ${state().closeCode}`}</Text> : null}
      <Text>{`Run: ${state().run}`}</Text>
      <Each of={state().lines}>
        {(line) => <Text>{`${line().role === "user" ? "You" : "Agent"}: ${line().text}`}</Text>}
      </Each>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
