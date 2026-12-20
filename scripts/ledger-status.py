#!/usr/bin/env python3
"""Rewrite docs/ledger/STATUS.md from docs/ledger/LEDGER.yaml (run from the repo root)."""
import yaml

LEDGER = "docs/ledger/LEDGER.yaml"
STATUS = "docs/ledger/STATUS.md"


def main() -> None:
    d = yaml.safe_load(open(LEDGER))
    items = d["items"]
    dropped = [i for i in items if str(i.get("evidence") or "").startswith("dropped")]
    live = [i for i in items if i not in dropped]
    st = lambda i: i.get("status") or "todo"
    done = [i for i in live if st(i) == "done"]
    flight = [i["id"] for i in live if st(i) in ("assigned", "in_progress", "review", "changes")]
    blocked = [i for i in live if st(i) == "blocked"]
    human = [i["id"] for i in blocked if i.get("owner") == "human"]
    attempts = sum(int(i.get("attempt") or 0) for i in items)
    out = [
        "# Ledger status",
        "",
        "_Rewritten by `scripts/ledger-status.py` on every ledger commit._",
        "",
        f"done {len(done)}/{len(live)} ({len(dropped)} dropped) · in-flight {', '.join(flight) or '—'} · "
        f"blocked {len(blocked)} (human: {', '.join(human) or '—'}) · attempts {attempts}/{d['budget']['max_total_attempts']}",
        "",
    ]
    goal = d.get("goal")
    if goal:
        by_id = {i["id"]: i for i in items}
        steps = [f"{x} {'✓' if st(by_id[x]) == 'done' else st(by_id[x])}" for x in goal["order"] if x in by_id]
        out += [f"Goal **{goal['name']}** ({goal['doc']}): " + " → ".join(steps), ""]
    out += [
        "## Per phase",
        "",
        "| Phase | Items | Done | In flight |",
        "| ----- | ----- | ---- | --------- |",
    ]
    for ph in d["phase_order"]:
        p = [i for i in live if i.get("phase") == ph]
        out.append(
            f"| {ph} | {len(p)} | {sum(st(i) == 'done' for i in p)} | {sum(i['id'] in flight for i in p)} |"
        )
    for ph in d["phase_order"]:
        p = [i for i in live if i.get("phase") == ph and st(i) != "done"]
        if not p:
            continue
        out += ["", f"## {ph} open items", "", "| Item | Owner | Lane | Status | Title |", "| ---- | ----- | ---- | ------ | ----- |"]
        for i in p:
            out.append(f"| {i['id']} | {i.get('owner') or 'worker'} | {i.get('lane') or 'rust'} | {st(i)} | {i['title']} |")
    out += ["", "## Waiting on the human", "", "| Item | Phase | Needed |", "| ---- | ----- | ------ |"]
    for i in blocked:
        if i.get("owner") == "human" or i.get("blocked_on") == "human":
            out.append(f"| {i['id']} | {i.get('phase')} | {' '.join(str(i.get('howto') or i['title']).split())} |")
    open(STATUS, "w").write("\n".join(out) + "\n")


if __name__ == "__main__":
    main()
