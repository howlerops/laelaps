//! `sm doctor` / `sm setup` decisions (M7-007), on fake PATH directories.

use std::fs;
use std::path::Path;

use runner::setup::{Report, Step, login_args};

fn exe(dir: &Path, name: &str) {
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn nothing_installed_asks_for_bun_first() {
    let bin = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let report = Report::collect(bin.path().as_os_str(), home.path());
    assert_eq!(report.next_step(), Step::InstallBun);
    let text = report.render();
    assert!(text.contains("  missing  omp\n"), "{text}");
    assert!(text.contains("bun: missing"), "{text}");
    assert!(text.contains("default harness: none found"), "{text}");
}

#[test]
fn bun_without_omp_asks_to_install_omp() {
    let bin = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    exe(bin.path(), "bun");
    exe(bin.path(), "claude-agent-acp");
    let report = Report::collect(bin.path().as_os_str(), home.path());
    assert_eq!(report.next_step(), Step::InstallOmp);
    assert_eq!(report.default_harness().unwrap().harness, "claude");
    assert!(
        report
            .next_step()
            .describe()
            .contains("bun add -g @oh-my-pi/pi-coding-agent")
    );
}

#[test]
fn omp_in_bun_global_bin_is_found_and_is_the_default() {
    let bin = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    exe(bin.path(), "claude-agent-acp");
    let bun_bin = home.path().join(".bun/bin");
    fs::create_dir_all(&bun_bin).unwrap();
    exe(&bun_bin, "bun");
    exe(&bun_bin, "omp");
    let report = Report::collect(bin.path().as_os_str(), home.path());
    assert_eq!(report.default_harness().unwrap().harness, "omp");
    assert_eq!(report.next_step(), Step::Login(bun_bin.join("omp")));
    let text = report.render();
    assert!(text.contains("omp acp"), "{text}");
    assert!(text.contains("default harness: omp"), "{text}");
}

#[test]
fn login_passes_the_provider_through() {
    assert_eq!(login_args(None), ["login"]);
    assert_eq!(login_args(Some("anthropic")), ["login", "anthropic"]);
    assert_eq!(login_args(Some("  ")), ["login"]);
}
