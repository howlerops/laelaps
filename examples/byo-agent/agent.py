#!/usr/bin/env python3
"""A small outside ("bring your own") A2A 1.0 agent for sprite-machine (M5-013).

It stands in for a third-party agent: its own process, its own card, no code from this repo.
Python 3 standard library only, so it runs anywhere `python3` does.

It answers JSON-RPC over HTTP at /a2a:

- SendMessage: one reply, a completed task with a "notes.md" artifact.
- SendStreamingMessage: the same work as an SSE stream: the task, a progress message, the
  artifact in two chunks, then the completed status.
- SubscribeToTask: the task's stream again, from the start (A2A lets an agent replay; the hub
  keeps each event once).
- GetTask: the task as it stands.

It serves its Agent Card at /.well-known/agent-card.json. GET /calls lists the JSON-RPC methods
it was called with, for the e2e check.

    python3 examples/byo-agent/agent.py --port 0
    python3 examples/byo-agent/agent.py --port 8080 --drop-first-stream

--drop-first-stream cuts the first streaming answer in the middle of an event, as a dropped
connection would, so the caller has to resubscribe. The first stdout line is
"listening on http://127.0.0.1:<port>".
"""

import argparse
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOCK = threading.Lock()
CALLS = []
TASKS = {}
STATE = {"drop": False, "dropped": False, "next": 0}


def now():
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())


def card(base, name):
    return {
        "name": name,
        "description": "Reads a note and writes it up as a short summary.",
        "supportedInterfaces": [
            {"url": base + "/a2a", "protocolBinding": "JSONRPC", "protocolVersion": "1.0"}
        ],
        "version": "1.0.0",
        "capabilities": {"streaming": True, "pushNotifications": False},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain", "text/markdown"],
        "skills": [
            {
                "id": "summarize",
                "name": "Summarize",
                "description": "Writes a short summary of a note.",
                "tags": ["notes"],
            }
        ],
    }


def text_of(message):
    return " ".join(p.get("text", "") for p in message.get("parts", []) if "text" in p).strip()


def agent_message(task_id, message_id, text):
    return {
        "messageId": message_id,
        "taskId": task_id,
        "role": "ROLE_AGENT",
        "parts": [{"text": text}],
    }


def plan(message):
    """The frames of one task, in order, and the finished task."""
    with LOCK:
        STATE["next"] += 1
        n = STATE["next"]
    task_id, context_id = "nt_%d" % n, "nc_%d" % n
    note = text_of(message) or "(empty note)"
    words = len(note.split())
    user = dict(message)
    user["taskId"] = task_id
    first = agent_message(task_id, "nm_%d_1" % n, "Reading your note.")
    half = agent_message(task_id, "nm_%d_2" % n, "Counted %d words." % words)
    done = agent_message(task_id, "nm_%d_3" % n, "Done: the summary is in notes.md.")
    chunk_one = "# Summary\n\n"
    chunk_two = "- %d words\n- starts with: %s\n" % (words, note.split()[0] if words else "-")

    def artifact(text, append, last):
        return {
            "artifactUpdate": {
                "taskId": task_id,
                "contextId": context_id,
                "artifact": {"artifactId": "notes", "name": "notes.md", "parts": [{"text": text}]},
                "append": append,
                "lastChunk": last,
            }
        }

    def status(state, msg):
        return {
            "statusUpdate": {
                "taskId": task_id,
                "contextId": context_id,
                "status": {"state": state, "timestamp": now(), "message": msg},
            }
        }

    frames = [
        {
            "task": {
                "id": task_id,
                "contextId": context_id,
                "status": {"state": "TASK_STATE_WORKING", "timestamp": now()},
                "history": [user, first],
            }
        },
        artifact(chunk_one, False, False),
        status("TASK_STATE_WORKING", half),
        artifact(chunk_two, True, True),
        status("TASK_STATE_COMPLETED", done),
    ]
    finished = {
        "id": task_id,
        "contextId": context_id,
        "status": {"state": "TASK_STATE_COMPLETED", "timestamp": now(), "message": done},
        "history": [user, first, half, done],
        "artifacts": [
            {"artifactId": "notes", "name": "notes.md", "parts": [{"text": chunk_one + chunk_two}]}
        ],
    }
    with LOCK:
        TASKS[task_id] = (frames, finished)
    return frames, finished


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "byo-agent/1.0"

    def log_message(self, *args):
        pass

    def json_answer(self, status, value):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def base(self):
        return "http://%s:%d" % self.server.server_address[:2]

    def do_GET(self):
        if self.path.endswith("/.well-known/agent-card.json"):
            self.json_answer(200, card(self.base(), self.server.agent_name))
        elif self.path == "/calls":
            with LOCK:
                self.json_answer(200, {"calls": list(CALLS)})
        else:
            self.json_answer(404, {"error": "not found"})

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        try:
            call = json.loads(self.rfile.read(length) or b"null")
        except ValueError:
            call = None
        if not isinstance(call, dict) or self.path != "/a2a":
            self.json_answer(400, {"jsonrpc": "2.0", "id": None,
                                   "error": {"code": -32700, "message": "bad request"}})
            return
        method, rid, params = call.get("method"), call.get("id"), call.get("params") or {}
        with LOCK:
            CALLS.append(method)
        if method == "SendMessage":
            _, finished = plan(params.get("message") or {})
            self.json_answer(200, {"jsonrpc": "2.0", "id": rid, "result": {"task": finished}})
        elif method == "SendStreamingMessage":
            frames, _ = plan(params.get("message") or {})
            with LOCK:
                drop = STATE["drop"] and not STATE["dropped"]
                STATE["dropped"] = STATE["dropped"] or drop
            self.stream(rid, frames, cut_after=2 if drop else None)
        elif method == "SubscribeToTask":
            with LOCK:
                known = TASKS.get(params.get("id"))
            if known is None:
                self.rpc_error(rid, -32001, "task not found")
            else:
                self.stream(rid, known[0], cut_after=None)
        elif method == "GetTask":
            with LOCK:
                known = TASKS.get(params.get("id"))
            if known is None:
                self.rpc_error(rid, -32001, "task not found")
            else:
                self.json_answer(200, {"jsonrpc": "2.0", "id": rid, "result": known[1]})
        else:
            self.rpc_error(rid, -32601, "method not found")

    def rpc_error(self, rid, code, message):
        self.json_answer(200, {"jsonrpc": "2.0", "id": rid,
                               "error": {"code": code, "message": message}})

    def stream(self, rid, frames, cut_after):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        for i, frame in enumerate(frames):
            line = "data: " + json.dumps({"jsonrpc": "2.0", "id": rid, "result": frame}) + "\n\n"
            if cut_after is not None and i == cut_after:
                # Half an event, then the connection goes away.
                self.wfile.write(line[: len(line) // 2].encode())
                self.wfile.flush()
                self.close_connection = True
                return
            self.wfile.write(line.encode())
            self.wfile.flush()
            time.sleep(0.05)
        self.close_connection = True


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--name", default="note-taker")
    parser.add_argument("--drop-first-stream", action="store_true")
    args = parser.parse_args()
    STATE["drop"] = args.drop_first_stream
    server = ThreadingHTTPServer((args.host, args.port), Handler)
    server.daemon_threads = True
    server.agent_name = args.name
    print("listening on http://%s:%d" % server.server_address[:2], flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
