//! omp renderer: snapshot of the full fixture and of the default Loadout.

mod common;

use loadout::render::{Kind, Level, render};
use loadout::{Loadout, default_loadout};

#[test]
fn fixture_snapshot() {
    let r = render(&common::fixture("render"), None).unwrap();
    assert_eq!(r.kind, Kind::Omp);
    assert_eq!(
        (r.launch.command.as_str(), r.launch.args.as_slice()),
        ("omp", &["acp".to_owned()][..])
    );
    for f in [
        ".omp/commands/review.md",
        ".omp/prompts/bug.md",
        ".omp/prompts/review.md",
        ".omp/agents/reviewer.md",
        ".omp/mcp.json",
        ".omp/hooks/pre/sm-loadout.ts",
        ".omp/settings.json",
    ] {
        assert!(r.files.contains_key(f), "missing {f}");
    }
    assert_eq!(r.skills.len(), 2);
    assert_eq!(r.session_mcp.len(), 3);
    assert!(
        r.reports
            .iter()
            .any(|x| x.level == Level::Unsupported && x.name == "child")
    );
    common::snapshot("omp", &r.snapshot());
}

#[test]
fn default_loadout_renders_for_omp() {
    let d = default_loadout();
    d.validate().unwrap();
    let r = render(&d, None).unwrap();
    assert_eq!(r.kind, Kind::Omp);
    assert_eq!(r.session_mcp[0]["name"], "fleet");
    assert!(r.reports.is_empty(), "{:?}", r.reports);
    common::snapshot("omp-default", &r.snapshot());
}

#[test]
fn errors() {
    let mut l: Loadout = common::fixture("render");
    assert!(render(&l, Some("nope")).is_err());
    l.harness = None;
    assert_eq!(
        render(&l, None),
        Err(loadout::render::RenderError::NoHarness)
    );
}
