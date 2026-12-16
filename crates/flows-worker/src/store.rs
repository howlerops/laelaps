//! [`FlowStore`] over the Flow DO's SQLite (`ctx.storage().sql()`), wasm32 only. One
//! database per run: `flow_runs` holds its one row, `flow_steps` a row per step and
//! iteration. Each row keeps its columns for queries and its full JSON for loading.

use flow::engine::{FlowStore, RunRow, StepRow};
use serde::Deserialize;
use serde_json::Value;
use worker::{SqlStorage, SqlStorageValue};

use crate::agent::TaskRow;

const SCHEMA: [&str; 5] = [
    "CREATE TABLE IF NOT EXISTS flow_runs (
       run_id TEXT PRIMARY KEY, status TEXT NOT NULL, created_ms INTEGER NOT NULL,
       updated_ms INTEGER NOT NULL, json TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS flow_steps (
       run_id TEXT NOT NULL, step_id TEXT NOT NULL, iteration INTEGER NOT NULL,
       attempt INTEGER NOT NULL, status TEXT NOT NULL, output TEXT,
       idempotency_key TEXT NOT NULL, started_ms INTEGER NOT NULL, due_ms INTEGER,
       json TEXT NOT NULL, PRIMARY KEY (run_id, step_id, iteration))",
    // M5C-003b: the run's org (whose agents its agent steps ask) and other run facts.
    "CREATE TABLE IF NOT EXISTS flow_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    // M5C-003b: an agent step's open attempt (crate::agent::TaskRow), keyed by its idempotency key.
    "CREATE TABLE IF NOT EXISTS agent_tasks (key TEXT PRIMARY KEY, json TEXT NOT NULL)",
    // M5C-009b: every child thread the run's agent steps made, kept after the attempt ends,
    // so the budget can read what they spent.
    "CREATE TABLE IF NOT EXISTS child_threads (thread_id TEXT PRIMARY KEY)",
];

pub struct SqlFlowStore {
    sql: SqlStorage,
}

#[derive(Deserialize)]
struct JsonRow {
    json: String,
}

fn int(value: u64) -> SqlStorageValue {
    SqlStorageValue::Integer(i64::try_from(value).unwrap_or(i64::MAX))
}

fn text(value: &str) -> SqlStorageValue {
    SqlStorageValue::String(value.to_owned())
}

impl SqlFlowStore {
    pub fn open(sql: SqlStorage) -> Result<Self, String> {
        let store = Self { sql };
        for statement in SCHEMA {
            store.run(statement, Vec::new())?;
        }
        Ok(store)
    }

    fn run(&self, query: &str, bindings: Vec<SqlStorageValue>) -> Result<(), String> {
        self.sql
            .exec(query, Some(bindings))
            .map_err(|e| e.to_string())?
            .to_array::<Value>()
            .map(drop)
            .map_err(|e| e.to_string())
    }

    fn json_rows(&self, query: &str) -> Result<Vec<String>, String> {
        let rows: Vec<JsonRow> = self
            .sql
            .exec(query, None)
            .map_err(|e| e.to_string())?
            .to_array()
            .map_err(|e| e.to_string())?;
        Ok(rows.into_iter().map(|row| row.json).collect())
    }
}

/// The run's facts and its agent steps' open attempts (M5C-003b), beside the engine's tables.
pub struct AgentStore {
    sql: SqlStorage,
}

#[derive(Deserialize)]
struct MetaRow {
    value: String,
}

impl AgentStore {
    /// Over the same database as [`SqlFlowStore::open`], which made the tables.
    pub fn new(sql: SqlStorage) -> Self {
        Self { sql }
    }

    fn run(&self, query: &str, bindings: Vec<SqlStorageValue>) -> Result<(), String> {
        self.sql
            .exec(query, Some(bindings))
            .map_err(|e| e.to_string())?
            .to_array::<Value>()
            .map(drop)
            .map_err(|e| e.to_string())
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        let rows: Vec<MetaRow> = self
            .sql
            .exec(
                "SELECT value FROM flow_meta WHERE key = ?",
                Some(vec![text(key)]),
            )
            .ok()?
            .to_array()
            .ok()?;
        rows.into_iter().next().map(|row| row.value)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.run(
            "INSERT INTO flow_meta (key, value) VALUES (?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            vec![text(key), text(value)],
        )
    }

    pub fn rows(&self) -> Vec<TaskRow> {
        let rows: Vec<JsonRow> = self
            .sql
            .exec("SELECT json FROM agent_tasks ORDER BY key", None)
            .and_then(|cursor| cursor.to_array())
            .unwrap_or_default();
        rows.into_iter()
            .filter_map(|row| serde_json::from_str(&row.json).ok())
            .collect()
    }

    pub fn has(&self, key: &str) -> bool {
        self.rows().iter().any(|row| row.key == key)
    }

    /// Saves an open attempt; its child thread is recorded for the budget too.
    pub fn save(&self, row: &TaskRow) -> Result<(), String> {
        if let Some(thread_id) = row.child["thread_id"].as_str() {
            self.add_thread(thread_id)?;
        }
        let json = serde_json::to_string(row).map_err(|e| e.to_string())?;
        self.run(
            "INSERT INTO agent_tasks (key, json) VALUES (?, ?)
             ON CONFLICT (key) DO UPDATE SET json = excluded.json",
            vec![text(&row.key), text(&json)],
        )
    }

    pub fn remove(&self, key: &str) -> Result<(), String> {
        self.run("DELETE FROM agent_tasks WHERE key = ?", vec![text(key)])
    }

    /// Records a child thread of the run (once).
    pub fn add_thread(&self, thread_id: &str) -> Result<(), String> {
        self.run(
            "INSERT INTO child_threads (thread_id) VALUES (?) ON CONFLICT (thread_id) DO NOTHING",
            vec![text(thread_id)],
        )
    }

    /// Every child thread the run made, in order.
    pub fn threads(&self) -> Vec<String> {
        #[derive(Deserialize)]
        struct ThreadRow {
            thread_id: String,
        }
        let rows: Vec<ThreadRow> = self
            .sql
            .exec(
                "SELECT thread_id FROM child_threads ORDER BY thread_id",
                None,
            )
            .and_then(|cursor| cursor.to_array())
            .unwrap_or_default();
        rows.into_iter().map(|row| row.thread_id).collect()
    }
}

impl FlowStore for SqlFlowStore {
    fn load_run(&self) -> Result<Option<RunRow>, String> {
        self.json_rows("SELECT json FROM flow_runs LIMIT 1")?
            .into_iter()
            .next()
            .map(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
            .transpose()
    }

    fn save_run(&mut self, run: &RunRow) -> Result<(), String> {
        let json = serde_json::to_string(run).map_err(|e| e.to_string())?;
        self.run(
            "INSERT INTO flow_runs (run_id, status, created_ms, updated_ms, json)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (run_id) DO UPDATE SET status = excluded.status,
               updated_ms = excluded.updated_ms, json = excluded.json",
            vec![
                text(&run.run_id),
                text(run.status.as_str()),
                int(run.created_ms),
                int(run.updated_ms),
                text(&json),
            ],
        )
    }

    fn load_steps(&self) -> Result<Vec<StepRow>, String> {
        self.json_rows("SELECT json FROM flow_steps ORDER BY started_ms, step_id")?
            .into_iter()
            .map(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
            .collect()
    }

    fn save_step(&mut self, step: &StepRow) -> Result<(), String> {
        let json = serde_json::to_string(step).map_err(|e| e.to_string())?;
        let output = step.output.as_ref().map(Value::to_string);
        self.run(
            "INSERT INTO flow_steps (run_id, step_id, iteration, attempt, status, output,
               idempotency_key, started_ms, due_ms, json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (run_id, step_id, iteration) DO UPDATE SET attempt = excluded.attempt,
               status = excluded.status, output = excluded.output,
               idempotency_key = excluded.idempotency_key, started_ms = excluded.started_ms,
               due_ms = excluded.due_ms, json = excluded.json",
            vec![
                text(&step.run_id),
                text(&step.step_id),
                int(u64::from(step.iteration)),
                int(u64::from(step.attempt)),
                text(step.status.as_str()),
                output.map_or(SqlStorageValue::Null, |o| text(&o)),
                text(&step.idempotency_key),
                int(step.started_ms),
                step.due_ms.map_or(SqlStorageValue::Null, int),
                text(&json),
            ],
        )
    }
}
