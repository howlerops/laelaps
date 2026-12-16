// The hub tests' one way to the hub. A test file has no network, so each call opens this app with
// the request in its storage (`req`: { method, url, headers, body }); it makes the call and shows
// `res:{"status":…,"body":…}`, which the test reads. Only the tests open it; `sm ui` never does.
import { mount, signal, Storage, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function Bridge() {
  const out = signal("waiting");
  void Storage.getItem("req").then(async (raw) => {
    try {
      const req = JSON.parse(raw ?? "{}");
      const reply = await fetch(req.url, {
        method: req.method ?? "GET",
        headers: req.headers ?? {},
        body: req.body === undefined ? undefined : JSON.stringify(req.body),
        redirect: req.redirect ?? "follow",
      });
      const text = await reply.text();
      let body: unknown = text;
      try {
        body = text ? JSON.parse(text) : null;
      } catch {
        // not JSON: kept as text
      }
      out.set(`res:${JSON.stringify({ status: reply.status, body, location: reply.headers.get("location") })}`);
    } catch (error) {
      out.set(`res:${JSON.stringify({ status: 0, body: String(error) })}`);
    }
  });
  return (
    <View>
      <Text testID="out">{out()}</Text>
    </View>
  );
}

mount(() => <Window id="main">{Bridge}</Window>);
