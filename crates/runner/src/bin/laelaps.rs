//! `laelaps`: the same program as `sm`, under the product's name. `sm` stays the short name and
//! the one scripts, sandboxes and the workspace image call; both run `src/main.rs`.

#[path = "../main.rs"]
mod sm;

fn main() -> anyhow::Result<()> {
    sm::main()
}
