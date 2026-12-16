//! [`FlowStore`] over the Flow DO's SQLite (`ctx.storage().sql()`), wasm32 only. One
//! database per run: `flow_runs` holds its one row, `flow_steps` a row per step and
//! iteration. Each row keeps its columns for queries and its full JSON for loading.

use flow::engine::{FlowStore, RunRow, StepRow};
use serde::Deserialize;
use serde_json::Value;
use worker::{SqlStorage, SqlStorageValue};

const SCHEMA: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS flow_runs (
       run_id TEXT PRIMARY KEY, status TEXT NOT NULL, created_ms INTEGER NOT NULL,
       updated_ms INTEGER NOT NULL, json TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS flow_steps (
       run_id TEXT NOT NULL, step_id TEXT NOT NULL, iteration INTEGER NOT NULL,
       attempt INTEGER NOT NULL, status TEXT NOT NULL, output TEXT,
       idempotency_key TEXT NOT NULL, started_ms INTEGER NOT NULL, due_ms INTEGER,
       json TEXT NOT NULL, PRIMARY KEY (run_id, step_id, iteration))",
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
