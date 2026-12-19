//! `laelaps`: the product's command. `sm` is its short name, the same program, and the binary
//! scripts, sandboxes and the workspace image call (and whose sha256 CI pins); both run
//! `src/main.rs`.

#[path = "../main.rs"]
mod sm;

fn main() -> anyhow::Result<()> {
    sm::main()
}
