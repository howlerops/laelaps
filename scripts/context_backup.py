#!/usr/bin/env python3
"""CTX-005: the weekly copy of shared context, and the way back from one (docs/ops/dr.md).

A copy is one JSON file: every row of `context_entries` and `context_words` (the earlier
wordings), with the id, slug and name of the orgs they belong to. Nothing here talks to Cloudflare
or prints an entry's words; .github/workflows/context-backup.yml runs wrangler around it.

  context_backup.py query                       the one SELECT a copy is read with
  context_backup.py pack RAW COPY               RAW (`wrangler d1 execute --json`) to a COPY
  context_backup.py list COPY                   ids, dates, states and sizes, never the words
  context_backup.py sql COPY [--entry ID]...    SQL that puts back what is missing
  context_backup.py check COPY                  restores COPY into a new, empty database of its own
                                                and compares every row
  context_backup.py same COPY COPY [--no-people]
                                                whether two copies hold the same rows

A restore only adds. An entry that is still in the database keeps the words it has now, and so do
its earlier wordings.
"""

import argparse
import json
import pathlib
import sqlite3
import sys
import time

FORMAT = 1
MIGRATIONS = pathlib.Path(__file__).resolve().parent.parent / "crates/hub/migrations"

# The columns a copy holds, the key first. A column a later migration adds must go here or in
# LEFT_OUT: context_backup_test.py fails until it does.
COLUMNS = {
    "context_entries": [
        "id", "org_id", "project", "kind", "state", "title", "body", "user_id", "agent",
        "thread_id", "task_id", "message_id", "replaces", "replaced_by", "version",
        "created_at_ms", "updated_at_ms", "changed_by",
    ],
    "context_words": [
        "entry_id", "version", "kind", "title", "body", "changed_by", "changed_at_ms",
    ],
    "orgs": ["id", "slug", "name"],
}
LEFT_OUT = {
    # Unused since 0078, except saved_key, which only tells a save sent twice from two saves.
    "context_entries": {
        "remote_id", "remote_rev", "synced_version", "theirs", "sync_error", "by_name",
        "saved_key",
    },
    "context_words": set(),
}
KEYS = {"context_entries": ("id",), "context_words": ("entry_id", "version"), "orgs": ("id",)}
PEOPLE = {"user_id", "changed_by"}
# Set last: an entry that arrives as kept and already replacing another would fire the trigger
# that replaces it (0078).
LINKS = ("replaces", "replaced_by")


class Bad(Exception):
    """What is wrong with a copy, in words that hold none of its text."""


def query() -> str:
    """One statement, so an entry and its wordings are read at the same moment; one row per
    record, so no single value grows with the table."""
    parts = []
    for table, columns in COLUMNS.items():
        fields = ", ".join(f"'{c}', {c}" for c in columns)
        only = " WHERE id IN (SELECT org_id FROM context_entries)" if table == "orgs" else ""
        parts.append(f"SELECT '{table}' AS t, json_object({fields}) AS r FROM {table}{only}")
    return " UNION ALL ".join(parts)


def ordered(rows: dict) -> dict:
    return {
        table: sorted(rows[table], key=lambda row: tuple(row[k] for k in KEYS[table]))
        for table in COLUMNS
    }


def copy_of(records, now_ms: int) -> dict:
    rows = {table: [] for table in COLUMNS}
    for table, text in records:
        rows[table].append(json.loads(text))
    copy = {"format": FORMAT, "made_at_ms": now_ms, **ordered(rows)}
    validate(copy)
    return copy


def pack(raw, now_ms: int) -> dict:
    """The answer of `wrangler d1 execute --json` to `query`, as a copy."""
    if not (isinstance(raw, list) and len(raw) == 1 and raw[0].get("success") is True):
        raise Bad("the database did not answer the query with success")
    return copy_of(((row["t"], row["r"]) for row in raw[0]["results"]), now_ms)


def validate(copy: dict) -> None:
    if copy.get("format") != FORMAT:
        raise Bad(f"format {copy.get('format')!r}, this script reads {FORMAT}")
    for table, columns in COLUMNS.items():
        for row in copy[table]:
            if set(row) != set(columns):
                raise Bad(f"a row of {table} does not have the columns of format {FORMAT}")
    entries = {row["id"]: row for row in copy["context_entries"]}
    orgs = {row["id"] for row in copy["orgs"]}
    if any(row["org_id"] not in orgs for row in entries.values()):
        raise Bad("an entry's org is missing")
    if any(row["entry_id"] not in entries for row in copy["context_words"]):
        raise Bad("an earlier wording's entry is missing")


def literal(value) -> str:
    if value is None:
        return "NULL"
    if isinstance(value, bool) or not isinstance(value, (int, str)):
        raise Bad("a value is neither a number, a text nor empty")
    if isinstance(value, int):
        return str(value)
    return "'" + value.replace("'", "''") + "'"


def value_sql(column: str, value) -> str:
    # Somebody who is not in this database any more becomes nobody, as when their account goes.
    if column in PEOPLE and value is not None:
        return f"(SELECT id FROM users WHERE id = {literal(value)})"
    return literal(value)


def insert(table: str, row: dict, extra: dict | None = None) -> str:
    fields = {c: value_sql(c, v) for c, v in row.items() if c not in LINKS} | (extra or {})
    return (
        f"INSERT INTO {table} ({', '.join(fields)}) VALUES ({', '.join(fields.values())}) "
        f"ON CONFLICT ({', '.join(KEYS[table])}) DO NOTHING;"
    )


def restore_sql(copy: dict, only: list[str] | None = None) -> str:
    """SQL for a database with the hub's migrations. saved_key marks the entries this restore put
    back, so the links are set on those alone and never on an entry that was still there."""
    validate(copy)
    entries = [r for r in copy["context_entries"] if not only or r["id"] in only]
    missing = set(only or []) - {r["id"] for r in entries}
    if missing:
        raise Bad(f"not in this copy: {', '.join(sorted(missing))}")
    ids = {r["id"] for r in entries}
    org_ids = {r["org_id"] for r in entries}
    out = [insert("orgs", r) for r in copy["orgs"] if r["id"] in org_ids]
    out += [
        insert("context_entries", r, {"saved_key": literal("restore:" + r["id"])}) for r in entries
    ]
    out += [insert("context_words", r) for r in copy["context_words"] if r["entry_id"] in ids]
    out += [
        f"UPDATE context_entries SET replaces = {literal(r['replaces'])}, "
        f"replaced_by = {literal(r['replaced_by'])}, saved_key = NULL "
        f"WHERE id = {literal(r['id'])} AND saved_key = {literal('restore:' + r['id'])};"
        for r in entries
    ]
    return "\n".join(out) + "\n"


def new_database() -> sqlite3.Connection:
    """An empty database in memory with every migration of the hub."""
    db = sqlite3.connect(":memory:")
    for file in sorted(MIGRATIONS.glob("*.sql")):
        db.executescript(file.read_text())
    db.execute("PRAGMA foreign_keys = ON")
    return db


def differences(a: dict, b: dict, people: bool = True) -> list[str]:
    """What differs, by table and key, never the words."""
    found = []
    for table in COLUMNS:
        left, right = (
            {tuple(r[k] for k in KEYS[table]): r for r in copy[table]} for copy in (a, b)
        )
        for key in sorted(left.keys() | right.keys()):
            one, two = left.get(key), right.get(key)
            name = f"{table} {' '.join(map(str, key))}"
            if one is None or two is None:
                found.append(f"{name}: only in the {'second' if one is None else 'first'}")
                continue
            columns = [
                c for c in COLUMNS[table]
                if one[c] != two[c] and (people or c not in PEOPLE)
            ]
            if columns:
                found.append(f"{name}: {', '.join(columns)}")
    return found


def check(copy: dict) -> None:
    db = new_database()
    people = {
        row[c]
        for table in ("context_entries", "context_words")
        for row in copy[table]
        for c in PEOPLE & row.keys()
        if row[c] is not None
    }
    db.executemany("INSERT INTO users (id) VALUES (?)", [(p,) for p in sorted(people)])
    db.executescript(restore_sql(copy))
    found = differences(copy, copy_of(db.execute(query()), copy["made_at_ms"]))
    if found:
        raise Bad("the restored rows differ: " + "; ".join(found[:20]))
    if db.execute("PRAGMA foreign_key_check").fetchall():
        raise Bad("the restored rows point at rows that are not there")


def counts(copy: dict) -> str:
    return f"{len(copy['context_entries'])} entries, {len(copy['context_words'])} earlier wordings"


def day(ms: int) -> str:
    return time.strftime("%Y-%m-%d %H:%M", time.gmtime(ms / 1000))


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("query")
    for name, files in (("pack", 2), ("list", 1), ("sql", 1), ("check", 1), ("same", 2)):
        command = commands.add_parser(name)
        command.add_argument("files", nargs=files, type=pathlib.Path)
        if name == "sql":
            command.add_argument("--entry", action="append", metavar="ID")
        if name == "same":
            command.add_argument("--no-people", action="store_true")
    args = parser.parse_args(argv)
    if args.command == "query":
        print(query())
        return 0
    try:
        first = json.loads(args.files[0].read_text())
        if args.command == "pack":
            copy = pack(first, int(time.time() * 1000))
            args.files[1].write_text(json.dumps(copy, ensure_ascii=False, indent=1) + "\n")
            print(counts(copy))
            return 0
        validate(first)
        if args.command == "list":
            print(f"made {day(first['made_at_ms'])} UTC: {counts(first)}")
            for row in first["context_entries"]:
                print(
                    f"{row['id']}  {day(row['updated_at_ms'])}  {row['state']:<9} {row['kind']:<8} "
                    f"version {row['version']}, {len(row['body'])} characters  {row['project']}"
                )
        elif args.command == "sql":
            sys.stdout.write(restore_sql(first, args.entry))
        elif args.command == "check":
            check(first)
            print(f"restored into an empty database, every row the same: {counts(first)}")
        else:
            second = json.loads(args.files[1].read_text())
            validate(second)
            found = differences(first, second, people=not args.no_people)
            if found:
                raise Bad("; ".join(found[:20]))
            print(f"the same: {counts(first)}")
    except (Bad, KeyError, TypeError, AttributeError, ValueError, sqlite3.Error) as error:
        # A parse error can quote what it read, so only Bad's own words are shown.
        print(str(error) if isinstance(error, Bad) else f"failed: {type(error).__name__}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
