# A sample outside (BYO) A2A agent

`agent.py` is a small A2A 1.0 agent that stands in for a third-party one: its own process, its
own Agent Card, Python 3 standard library only. It reads a note and writes a short summary as a
`notes.md` artifact, streaming its progress.

```sh
python3 examples/byo-agent/agent.py --port 8080
```

Register it with a hub (an org admin; the hub must be able to reach it):

```sh
curl -X POST "$HUB/v1/agents" -H "Authorization: Bearer $TOKEN" \
  -d '{"kind": "byo", "name": "note-taker", "url": "https://agents.example.com/"}'
```

A hub only fetches public `https` URLs. For an agent on your own network, approve its URL on a
machine that runs `sm rc` and register it through that machine (docs/specs/tunnel.md §3.9):

```sh
sm relay add http://10.0.0.5:8080/      # on the machine, then restart sm rc
curl -X POST "$HUB/v1/agents" -H "Authorization: Bearer $TOKEN" \
  -d '{"kind": "byo", "name": "note-taker", "url": "http://10.0.0.5:8080/", "via_machine_id": "mch_..."}'
```

`cargo run -p cli -- e2e byo` runs it against a local hub, both ways (docs: crates/cli/src/e2e/byo.rs).
Flags: `--port`, `--host`, `--name`, and `--drop-first-stream`, which cuts the first streaming
answer mid-event so the caller has to resubscribe. `GET /calls` lists the JSON-RPC methods it was
called with.
