//! The `sm` runner library: host modes (local, sandbox), tunnel client, TUI, pairing, server mode.
//! The `sm` binary is `src/main.rs`.

pub mod app_host;
pub mod checkpoint;
pub mod claude_code;
pub mod embed;
pub mod harness;
pub mod herdr;
pub mod host;
pub mod launch_branch;
pub mod login;
pub mod omp_bridge;
pub mod openai_borrow;
pub mod pulls;
pub mod qr;
pub mod relay;
pub mod server;
pub mod settings;
pub mod setup;
pub mod setup_copy;
pub mod sleep;
pub mod teumi_limit;
pub mod tracer;
pub mod trust;
pub mod tui;
pub mod tunnel;
pub mod ui_app;
pub mod uiconfig;
pub mod wake_note;
