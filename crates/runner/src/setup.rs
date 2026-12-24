//! `sm doctor` and `sm setup` (plan rev 7, D1 and D5; ledger M7-007).
//!
//! `sm doctor` reports which ACP harnesses this machine has and what is missing for the
//! default one, oh-my-pi (`omp`). `sm setup` walks through that list: it says how to install
//! omp when it is missing, then hands the terminal to `omp login` so the user signs in to their
//! model providers. Credentials stay where omp keeps them (`~/.omp`); `sm` never reads, copies
//! or prints them.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::harness::{self, Found, HARNESSES};

/// The npm package that ships the `omp` binary.
pub const OMP_PACKAGE: &str = "@oh-my-pi/pi-coding-agent";
/// The command that installs omp with Bun (omp runs on Bun).
pub const OMP_INSTALL: &str = "bun add -g @oh-my-pi/pi-coding-agent";
/// The command that installs Bun, from bun.sh.
pub const BUN_INSTALL: &str = "curl -fsSL https://bun.sh/install | bash";

/// What `sm doctor` found on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// Harnesses found, in table order.
    pub found: Vec<Found>,
    /// Where `bun` is, if it is on `PATH` or in `~/.bun/bin`.
    pub bun: Option<PathBuf>,
}

impl Report {
    /// Looks at `path_env` and `home` the way `sm rc` does (see [`harness::discover`]), and also
    /// in `home/.bun/bin`, where `bun add -g` puts its binaries.
    pub fn collect(path_env: &OsStr, home: &Path) -> Report {
        let mut dirs: Vec<PathBuf> = std::env::split_paths(path_env)
            .filter(|dir| !dir.as_os_str().is_empty())
            .collect();
        if !home.as_os_str().is_empty() {
            dirs.push(home.join(".bun/bin"));
        }
        let joined = std::env::join_paths(&dirs).unwrap_or_default();
        let found = harness::discover(&joined, home);
        let bun = dirs
            .iter()
            .map(|dir| dir.join("bun"))
            .find(|path| path.is_file());
        Report { found, bun }
    }

    /// The omp entry, when omp is installed.
    pub fn omp(&self) -> Option<&Found> {
        self.found.iter().find(|f| f.harness == "omp")
    }

    /// The harness `sm` starts by default: Teumi where it is installed, else the first one found
    /// in table order (omp first) ([`harness::default_found`], M4-009f).
    pub fn default_harness(&self) -> Option<&Found> {
        harness::default_found(&self.found)
    }

    /// The next step `sm setup` takes.
    pub fn next_step(&self) -> Step {
        match (self.omp(), &self.bun) {
            (Some(omp), _) => Step::Login(omp.program.clone()),
            (None, Some(_)) => Step::InstallOmp,
            (None, None) => Step::InstallBun,
        }
    }

    /// The `sm doctor` text: one line per harness in the table, then the next step.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("harnesses (ACP):\n");
        for h in HARNESSES {
            match self.found.iter().find(|f| f.harness == h.name) {
                Some(f) => {
                    let mut line = format!("  ok       {:<9} {}", h.name, f.program.display());
                    if !f.args.is_empty() {
                        line.push(' ');
                        line.push_str(&f.args.join(" "));
                    }
                    out.push_str(&line);
                    out.push('\n');
                }
                None => out.push_str(&format!("  missing  {}\n", h.name)),
            }
        }
        match &self.bun {
            Some(bun) => out.push_str(&format!("bun: {}\n", bun.display())),
            None => out.push_str("bun: missing (omp needs it)\n"),
        }
        match self.default_harness() {
            Some(f) => out.push_str(&format!("default harness: {}\n", f.harness)),
            None => out.push_str("default harness: none found\n"),
        }
        out.push_str(&format!("next: {}\n", self.next_step().describe()));
        out
    }
}

/// One step of `sm setup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Install Bun first; omp runs on it.
    InstallBun,
    /// Install omp with Bun.
    InstallOmp,
    /// Sign in to model providers with omp (the program found).
    Login(PathBuf),
}

impl Step {
    /// The step in words, for `sm doctor`.
    pub fn describe(&self) -> String {
        match self {
            Step::InstallBun => format!("install Bun ({BUN_INSTALL}), then run `sm setup`"),
            Step::InstallOmp => format!("install omp ({OMP_INSTALL}), then run `sm setup`"),
            Step::Login(_) => {
                "run `sm setup` to sign in to your model providers with omp".to_owned()
            }
        }
    }
}

/// The arguments `sm setup [provider]` passes to `omp login`: the provider id when one is given
/// (for example `anthropic` or `openai-codex`), so omp skips its picker.
pub fn login_args(provider: Option<&str>) -> Vec<String> {
    let mut args = vec!["login".to_owned()];
    if let Some(p) = provider.map(str::trim).filter(|p| !p.is_empty()) {
        args.push(p.to_owned());
    }
    args
}
