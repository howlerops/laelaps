#!/usr/bin/env python3
"""Tests of context_backup.py, against the hub's own migrations. Run: python3 scripts/context_backup_test.py"""

import json
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import context_backup as cb  # noqa: E402

ODD = "It's \"quoted\"; -- not a comment\n\ttabs, é, 狼, 🐺 and \\n; DROP TABLE x;"


def live() -> "cb.sqlite3.Connection":
    """A database with an entry in every state, made the way the hub makes them."""
    db = cb.new_database()
    db.executescript(
        "INSERT INTO orgs (id, slug, name) VALUES ('o1', 'one', 'One'), ('o2', 'two', 'Two'), ('o3', 'three', 'None');"
        "INSERT INTO users (id) VALUES ('u1'), ('u2');"
    )
    add(db, "e1", title="First")
    add(db, "e2", state="suggested", user=None, agent="teumi")
    add(db, "e3", org="o2", body=ODD)
    add(db, "e4", state="retired")
    add(db, "e5", state="dismissed", user=None)
    change(db, "e1", "Second", "u2", 20)
    change(db, "e1", ODD, "u1", 30)
    add(db, "e0", title="Takes its place", replaces="e1", at=40)
    return db


def add(db, id, org="o1", state="kept", user="u1", agent=None, title="T", body="B", replaces=None, at=10):
    db.execute(
        "INSERT INTO context_entries (id, org_id, project, kind, state, title, body, user_id, agent, "
        "replaces, created_at_ms, updated_at_ms, changed_by, saved_key) "
        "VALUES (?, ?, 'a/b', 'decision', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (id, org, state, title, body, user, agent, replaces, at, at, user, f"key-{id}"),
    )


def change(db, id, body, user, at):
    db.execute(
        "UPDATE context_entries SET body = ?, version = version + 1, changed_by = ?, updated_at_ms = ? WHERE id = ?",
        (body, user, at, id),
    )


def copy_of(db) -> dict:
    return cb.copy_of(db.execute(cb.query()), 1)


class ContextBackup(unittest.TestCase):
    def test_every_column_is_copied_or_left_out_on_purpose(self):
        db = cb.new_database()
        for table in ("context_entries", "context_words"):
            real = {row[1] for row in db.execute(f"PRAGMA table_info({table})")}
            self.assertEqual(real, set(cb.COLUMNS[table]) | cb.LEFT_OUT[table], table)

    def test_a_copy_holds_every_entry_and_every_earlier_wording(self):
        copy = copy_of(live())
        self.assertEqual([r["id"] for r in copy["context_entries"]], ["e0", "e1", "e2", "e3", "e4", "e5"])
        self.assertEqual([(r["version"], r["body"]) for r in copy["context_words"]], [(1, "B"), (2, "Second")])
        self.assertEqual([r["id"] for r in copy["orgs"]], ["o1", "o2"], "only the orgs that have entries")

    def test_a_copy_restores_into_an_empty_database_row_for_row(self):
        cb.check(copy_of(live()))

    def test_check_finds_a_row_that_does_not_come_back(self):
        copy = copy_of(live())
        copy["context_entries"][1]["kind"] = "nonsense"
        with self.assertRaises(cb.sqlite3.IntegrityError):
            cb.check(copy)

    def test_people_who_are_gone_become_nobody(self):
        copy, db = copy_of(live()), cb.new_database()
        db.executescript(cb.restore_sql(copy))
        back = copy_of(db)
        self.assertEqual(cb.differences(copy, back, people=False), [])
        self.assertTrue(all(r["user_id"] is None for r in back["context_entries"]))

    def test_a_restore_adds_what_is_missing_and_changes_nothing_else(self):
        db = live()
        copy = copy_of(db)
        change(db, "e3", "Newer words", "u2", 50)
        db.execute("DELETE FROM context_entries WHERE id = 'e0'")
        db.execute("UPDATE context_entries SET state = 'kept', replaced_by = NULL WHERE id = 'e1'")
        before = copy_of(db)
        db.executescript(cb.restore_sql(copy))
        db.executescript(cb.restore_sql(copy))
        self.assertEqual(
            cb.differences(before, copy_of(db)), ["context_entries e0: only in the second"]
        )
        self.assertEqual(
            db.execute("SELECT replaces, saved_key FROM context_entries WHERE id = 'e0'").fetchone(), ("e1", None)
        )

    def test_one_entry_comes_back_alone_with_its_earlier_wordings(self):
        db = live()
        copy = copy_of(db)
        db.execute("DELETE FROM context_entries WHERE id IN ('e1', 'e4')")
        self.assertEqual(db.execute("SELECT count(*) FROM context_words").fetchone(), (0,))
        db.executescript(cb.restore_sql(copy, ["e1"]))
        self.assertEqual(cb.differences(copy, copy_of(db)), ["context_entries e4: only in the first"])
        with self.assertRaisesRegex(cb.Bad, "not in this copy: nope"):
            cb.restore_sql(copy, ["nope"])

    def test_pack_refuses_an_answer_that_is_not_a_whole_one(self):
        rows = [{"t": t, "r": r} for t, r in live().execute(cb.query())]
        whole = [{"results": rows, "success": True}]
        self.assertEqual(cb.pack(whole, 1), copy_of(live()))
        for raw in ([], {"error": "x"}, [{"results": rows, "success": False}], whole * 2):
            with self.assertRaises(cb.Bad):
                cb.pack(raw, 1)
        no_orgs = [r for r in rows if r["t"] != "orgs"]
        with self.assertRaisesRegex(cb.Bad, "org is missing"):
            cb.pack([{"results": no_orgs, "success": True}], 1)

    def test_an_empty_shared_context_is_a_copy_too(self):
        copy = copy_of(cb.new_database())
        cb.check(json.loads(json.dumps(copy)))

    def test_no_message_quotes_an_entry(self):
        copy = copy_of(live())
        other = json.loads(json.dumps(copy).replace("Second", "Third"))
        self.assertEqual(cb.differences(copy, other), ["context_words e1 2: body"])


if __name__ == "__main__":
    unittest.main(warnings="ignore")
