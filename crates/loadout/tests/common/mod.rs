//! Shared helpers for the renderer snapshot tests.

use loadout::Loadout;

pub fn fixture(name: &str) -> Loadout {
    let path = format!("{}/tests/fixtures/{name}.yaml", env!("CARGO_MANIFEST_DIR"));
    Loadout::from_yaml(&std::fs::read_to_string(&path).unwrap())
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Compare with `tests/snapshots/<name>.snap`; `LOADOUT_UPDATE_SNAPSHOTS=1` rewrites it.
pub fn snapshot(name: &str, actual: &str) {
    let path = format!("{}/tests/snapshots/{name}.snap", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("LOADOUT_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{path} is missing; run with LOADOUT_UPDATE_SNAPSHOTS=1"));
    assert!(
        expected == actual,
        "{path} is out of date; rerun with LOADOUT_UPDATE_SNAPSHOTS=1 and review the diff.\n--- actual ---\n{actual}"
    );
}
