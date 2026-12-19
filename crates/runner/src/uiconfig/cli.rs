//! The `sm ui <subcommand>` arguments and commands. `sm ui` with no subcommand (or only flags)
//! still launches the app (`ui_app`); these words are the subcommands.

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};

use super::files;
use super::remote::{self, HttpApi};
use super::session::{self, SESSION_TOKEN_ENV, SessionStore};
use crate::login::CredentialStore;
use crate::login::flow::normalize_hub;

pub const USAGE: &str = concat!(
    "usage: laelaps ui [--hub <url>] [--target <t>] [--safe]   start the Laelaps app (--safe: built-in look, no mods)\n",
    "       laelaps ui init [--force]              write the UI folder and its AGENTS.md\n",
    "       laelaps ui check [--remote]            check every file (--remote: ask the hub too)\n",
    "       laelaps ui push [--force]              check, commit, upload to the hub\n",
    "       laelaps ui pull                        write the hub's copy into the folder\n",
    "       laelaps ui reset [<file>] [--remote]   back to the defaults (--remote: delete the synced copy)\n",
    "       laelaps ui path                        print the folder\n",
    "       laelaps ui migrate                     move the folder from ~/.config/sprite-machine/ui to ~/.config/laelaps/ui\n",
    "       laelaps ui login [--email <address>]   sign in for push and pull (email link)\n",
    "       laelaps ui logout\n",
    "  --dir <folder> uses another folder; --hub <url> picks the hub (default: your laelaps ui login)\n",
    "  `sm ui …` is the same command (`sm` is the short name).",
);

/// The subcommands (anything else after `sm ui` is the app's flags).
pub const SUBCOMMANDS: &[&str] = &[
    "init", "check", "push", "pull", "reset", "path", "migrate", "login", "logout",
];

pub fn is_subcommand(word: &str) -> bool {
    SUBCOMMANDS.contains(&word)
}

/// A parsed `sm ui <subcommand> …`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub command: String,
    pub force: bool,
    pub remote: bool,
    pub hub: Option<String>,
    pub dir: Option<PathBuf>,
    pub email: Option<String>,
    pub file: Option<String>,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut it = args.iter();
    let command = it.next().filter(|c| is_subcommand(c)).ok_or(USAGE)?.clone();
    let mut parsed = Args {
        command: command.clone(),
        ..Args::default()
    };
    let allowed: &[&str] = match command.as_str() {
        "init" => &["--force", "--dir", "--hub"],
        "check" => &["--remote", "--dir", "--hub"],
        "push" => &["--force", "--dir", "--hub"],
        "pull" => &["--dir", "--hub"],
        "reset" => &["--remote", "--dir", "--hub"],
        "path" => &["--dir"],
        "migrate" => &[],
        "login" => &["--hub", "--email"],
        _ => &[],
    };
    while let Some(arg) = it.next() {
        let flag = arg.as_str();
        if flag.starts_with("--") && !allowed.contains(&flag) {
            return Err(format!("sm ui {command}: unknown flag {flag}\n{USAGE}"));
        }
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag {
            "--force" => parsed.force = true,
            "--remote" => parsed.remote = true,
            "--hub" => parsed.hub = Some(value()?),
            "--dir" => parsed.dir = Some(PathBuf::from(value()?)),
            "--email" => parsed.email = Some(value()?),
            file if command == "reset" && parsed.file.is_none() => {
                parsed.file = Some(file.to_owned())
            }
            other => return Err(format!("sm ui {command}: unexpected {other:?}\n{USAGE}")),
        }
    }
    if parsed.command == "reset" && parsed.remote && parsed.file.is_some() {
        return Err(
            "sm ui reset --remote deletes the whole synced profile; it takes no file".into(),
        );
    }
    Ok(parsed)
}

/// Where `sm ui` finds who is signed in: the `sm ui login` session, and the machine's `sm login`
/// (only for its hub URL; its credential is never used here).
pub struct Stores {
    pub sessions: SessionStore,
    pub machine: Option<CredentialStore>,
}

impl Stores {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            sessions: SessionStore::from_env()?,
            machine: CredentialStore::from_env().ok(),
        })
    }
}

/// The hub to use: `--hub`, else the `sm ui login` session's, else the machine login's.
fn pick_hub(flag: Option<&str>, stores: &Stores) -> Result<Option<String>> {
    if let Some(hub) = flag {
        return normalize_hub(hub)
            .map(Some)
            .map_err(|e| anyhow!("--hub: {e}"));
    }
    if let Some(session) = stores.sessions.load().unwrap_or(None) {
        return Ok(Some(session.hub));
    }
    Ok(stores
        .machine
        .as_ref()
        .and_then(|s| s.load().ok().flatten())
        .map(|login| login.hub))
}

/// The person's session for `hub` (`SM_SESSION_TOKEN` first). Errors say what to run.
fn api(flag: Option<&str>, stores: &Stores) -> Result<HttpApi> {
    let sessions = &stores.sessions;
    let hub = pick_hub(flag, stores)?;
    if let Some(token) = std::env::var(SESSION_TOKEN_ENV)
        .ok()
        .filter(|t| !t.is_empty())
    {
        let hub =
            hub.ok_or_else(|| anyhow!("{SESSION_TOKEN_ENV} is set but no hub: pass --hub <url>"))?;
        return HttpApi::new(&hub, &token);
    }
    let not_signed_in = || {
        anyhow!(
            "not signed in for sm ui: run `sm ui login{}`. (`sm login` pairs this machine; its \
             machine credential cannot read or write your UI profile.)",
            flag.map(|h| format!(" --hub {h}")).unwrap_or_default()
        )
    };
    let session = sessions.load()?.ok_or_else(not_signed_in)?;
    match hub {
        Some(hub) if hub != session.hub => bail!(
            "your sm ui session is for {}, not {hub}: run `sm ui login --hub {hub}`",
            session.hub
        ),
        _ => HttpApi::new(&session.hub, &session.token),
    }
}

/// Runs a parsed subcommand, writing to `out`.
pub async fn run(args: Args, stores: &Stores, out: &mut impl Write) -> Result<()> {
    if args.command == "migrate" {
        let folder = super::resolve()?;
        match super::migrate(&folder)? {
            super::Migrated::Moved => writeln!(
                out,
                "moved {} to {} (its git history too); a README in the old place points here",
                folder.old.display(),
                folder.new.display()
            )?,
            super::Migrated::NothingToMove => writeln!(
                out,
                "nothing to move: your UI folder is {}",
                folder.path.display()
            )?,
        }
        return Ok(());
    }
    let dir = match &args.dir {
        Some(dir) => dir.clone(),
        None => {
            let folder = super::resolve()?;
            if let Some(hint) = folder.hint() {
                // stderr: `laelaps ui path` prints only the folder on stdout.
                eprintln!("{hint}");
            }
            folder.path
        }
    };
    let needs_folder = || -> Result<()> {
        if !dir.join("settings.json").is_file() && !dir.join("AGENTS.md").is_file() {
            bail!("{} is not set up yet: run `sm ui init`", dir.display());
        }
        Ok(())
    };
    match args.command.as_str() {
        "path" => writeln!(out, "{}", dir.display())?,
        "init" => {
            let base = match pick_hub(args.hub.as_deref(), stores)? {
                Some(hub) => format!("{hub}/v1/ui/schema/"),
                None => super::PUBLIC_SCHEMA_BASE.to_owned(),
            };
            let report = files::init(&dir, args.force, &base)?;
            for file in &report.written {
                writeln!(out, "wrote {file}")?;
            }
            for file in &report.kept {
                writeln!(out, "kept {file} (it exists; --force replaces it)")?;
            }
            if let Some(backup) = &report.backup {
                writeln!(out, "copied the replaced files to {}", backup.display())?;
            }
            if report.git_initialised {
                writeln!(
                    out,
                    "made it a git repository (undo a change with `git revert`)"
                )?;
            }
            writeln!(
                out,
                "your UI folder is {}. Ask your coding agent to read its AGENTS.md.",
                dir.display()
            )?;
        }
        "check" => {
            needs_folder()?;
            let bundle = files::assemble(&dir)?;
            let problems = super::check::local(&bundle);
            for problem in &problems {
                writeln!(out, "{problem}")?;
            }
            if !problems.is_empty() {
                bail!(
                    "{} problem{} in {}",
                    problems.len(),
                    if problems.len() == 1 { "" } else { "s" },
                    dir.display()
                );
            }
            if args.remote {
                remote::check_remote(&api(args.hub.as_deref(), stores)?, &bundle, out).await?;
                writeln!(out, "ok: the folder and the hub agree it is valid")?;
            } else {
                writeln!(out, "ok")?;
            }
        }
        "push" => {
            needs_folder()?;
            let api = api(args.hub.as_deref(), stores)?;
            remote::push(&dir, &api, args.force, out).await?;
        }
        "pull" => {
            let api = api(args.hub.as_deref(), stores)?;
            remote::pull(&dir, &api, out).await?;
        }
        "reset" if args.remote => {
            let api = api(args.hub.as_deref(), stores)?;
            remote::reset_remote(&dir, &api, out).await?;
        }
        "reset" => {
            let report = files::reset(&dir, args.file.as_deref())?;
            for file in &report.written {
                writeln!(out, "restored {file}")?;
            }
            for file in &report.removed {
                writeln!(out, "removed {file}")?;
            }
            if let Some(backup) = &report.backup {
                writeln!(out, "copied the old files to {}", backup.display())?;
            }
            if report.written.is_empty() && report.removed.is_empty() {
                writeln!(out, "already the defaults")?;
            } else {
                writeln!(out, "run `sm ui push` to reset the web page and phones too")?;
            }
        }
        "login" => {
            let hub = pick_hub(args.hub.as_deref(), stores)?
                .ok_or_else(|| anyhow!("which hub? run `sm ui login --hub <url>`"))?;
            let stdin = std::io::stdin();
            session::login(
                &hub,
                args.email.clone(),
                &stores.sessions,
                &mut stdin.lock(),
                out,
                true,
            )
            .await?;
        }
        "logout" => session::logout(&stores.sessions, out).await?,
        other => bail!("sm ui: unknown command {other}\n{USAGE}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_each_subcommand() {
        let p = parse(&s(&["init", "--force"])).unwrap();
        assert!(p.force);
        let p = parse(&s(&["reset", "themes/warm.json", "--dir", "/x"])).unwrap();
        assert_eq!(p.file.as_deref(), Some("themes/warm.json"));
        assert_eq!(p.dir, Some(PathBuf::from("/x")));
        let p = parse(&s(&["push", "--hub", "https://hub.example.com", "--force"])).unwrap();
        assert_eq!(p.hub.as_deref(), Some("https://hub.example.com"));
        assert!(parse(&s(&["check", "--remote"])).unwrap().remote);
        assert!(parse(&s(&["reset", "--remote", "keys.json"])).is_err());
        assert!(parse(&s(&["pull", "--force"])).is_err());
        assert!(parse(&s(&["push", "extra"])).is_err());
        assert!(parse(&s(&["init", "--dir"])).is_err());
        assert!(
            parse(&s(&["--target", "web"])).is_err(),
            "not a subcommand: the app's flags"
        );
    }

    #[test]
    fn path_init_check_and_reset_work_offline() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("ui");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let stores = Stores {
            sessions: SessionStore::file_only(dir.path().join("session.json")),
            machine: None,
        };
        let go = |words: &[&str]| {
            let mut words = s(words);
            words.extend(s(&["--dir", d.to_str().unwrap()]));
            let mut out = Vec::new();
            let result = rt.block_on(run(parse(&words).unwrap(), &stores, &mut out));
            (result, String::from_utf8(out).unwrap())
        };
        let (result, out) = go(&["check"]);
        assert!(
            result.unwrap_err().to_string().contains("run `sm ui init`"),
            "{out}"
        );
        let (result, out) = go(&["init"]);
        result.unwrap();
        assert!(out.contains("wrote AGENTS.md"));
        let (result, out) = go(&["check"]);
        result.unwrap();
        assert_eq!(out, "ok\n");
        std::fs::write(d.join("settings.json"), "{\"density\": \"roomy\"}").unwrap();
        let (result, out) = go(&["check"]);
        assert_eq!(
            result.unwrap_err().to_string(),
            format!("1 problem in {}", d.display())
        );
        assert!(out.starts_with("settings.json: /density: "), "{out}");
        let (result, out) = go(&["reset", "settings.json"]);
        result.unwrap();
        assert!(out.contains("restored settings.json"));
        let (_, out) = go(&["path"]);
        assert_eq!(out.trim(), d.display().to_string());
        let (result, _) = go(&["push"]);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .starts_with("not signed in for sm ui: run `sm ui login`")
        );
    }
}
