//! `sm ui check`: the folder, assembled exactly as `sm ui push` would, through the hub's own
//! check (`hub::uiprofile::validate`: the schemas, the accessibility floor, Needs you, references
//! and secrets). The crate is shared, not copied, so the CLI and the hub cannot disagree. Each
//! problem is pointed back at its file: `file: /json/pointer: message`.

use serde_json::Value;

use super::files::{Bundle, FileProblem, locate};

/// The hub's problems (`{path, message}`, from its check or a `422`), as file problems.
pub fn map_problems(
    bundle: &Bundle,
    problems: impl IntoIterator<Item = (String, String)>,
) -> Vec<FileProblem> {
    problems
        .into_iter()
        .map(|(path, message)| {
            let (file, pointer) = locate(bundle, &path);
            FileProblem {
                file,
                pointer,
                message,
            }
        })
        .collect()
}

/// The `errors` of a hub answer (`422 invalid_profile`, `413 too_large`), as file problems.
pub fn from_hub_errors(bundle: &Bundle, body: &Value) -> Vec<FileProblem> {
    let errors = body["errors"].as_array().cloned().unwrap_or_default();
    map_problems(
        bundle,
        errors.iter().map(|e| {
            (
                e["path"].as_str().unwrap_or_default().to_owned(),
                e["message"].as_str().unwrap_or_default().to_owned(),
            )
        }),
    )
}

/// Every problem with the folder: the files that could not be read, then what the hub's check says.
pub fn local(bundle: &Bundle) -> Vec<FileProblem> {
    let mut problems = bundle.problems.clone();
    let bytes = serde_json::to_vec(&bundle.profile).unwrap_or_default();
    if let Err(found) = hub::uiprofile::validate::check(&bytes) {
        problems.extend(map_problems(
            bundle,
            found.into_iter().map(|p| (p.path, p.message)),
        ));
    }
    problems
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::uiconfig::files::{assemble, init};

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), false, crate::uiconfig::PUBLIC_SCHEMA_BASE).unwrap();
        dir
    }

    fn put(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn lines(dir: &Path) -> Vec<String> {
        local(&assemble(dir).unwrap())
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_fresh_folder_is_clean() {
        let dir = folder();
        assert_eq!(lines(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn errors_name_the_file_and_the_pointer_inside_it() {
        let dir = folder();
        let d = dir.path();
        put(
            d,
            "settings.json",
            r#"{"theme": "pale", "density": "roomy"}"#,
        );
        put(
            d,
            "themes/pale.json",
            r##"{"cssVars": {"light": {"muted-foreground": "#aaaaaa"}}}"##,
        );
        put(
            d,
            "layouts/main.json",
            r#"{"home": {"groups": [{"id": "working"}]}}"#,
        );
        put(
            d,
            "commands/x.json",
            r#"{"commands": [{"id": "ok", "title": "Ok", "run": {"sm": ["status"]}}, {"id": "Bad", "title": "t", "run": {"sm": ["x"]}}]}"#,
        );
        let found = lines(d);
        let has = |prefix: &str| found.iter().any(|l| l.starts_with(prefix));
        assert!(has("settings.json: /density: "), "{found:#?}");
        assert!(
            has(
                "themes/pale.json: /cssVars/light/muted-foreground: light: muted-foreground (#aaaaaa) on background (#fbfaf7) is 2.22:1"
            ),
            "{found:#?}"
        );
        assert!(has("layouts/main.json: /home/groups: "), "{found:#?}");
        assert!(has("commands/x.json: /commands/1/id: "), "{found:#?}");
    }

    #[test]
    fn a_secret_is_refused_without_echoing_it() {
        let dir = folder();
        let d = dir.path();
        let token = format!("smt_{}", "a1".repeat(32));
        put(
            d,
            "commands/leak.json",
            &format!(
                r#"{{"commands": [{{"id": "leak", "title": "Leak", "run": {{"prompt": "use {token}"}}}}]}}"#
            ),
        );
        let found = lines(d);
        assert!(
            found
                .iter()
                .any(|l| l.starts_with("commands/leak.json: /commands/0/run/prompt: ")),
            "{found:#?}"
        );
        assert!(found.iter().all(|l| !l.contains(&token)));
    }

    #[test]
    fn the_shared_fixtures_get_the_hub_s_answers() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/schema/fixtures");
        for (group, ok) in [
            ("valid", true),
            ("invalid-schema", false),
            ("invalid-hub", false),
        ] {
            for entry in std::fs::read_dir(root.join(group)).unwrap() {
                let path = entry.unwrap().path();
                let profile: Value =
                    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                if profile.get("version") != Some(&Value::from(1)) {
                    // wrong-version.json: the folder always writes version 1.
                    continue;
                }
                let dir = tempfile::tempdir().unwrap();
                crate::uiconfig::files::disassemble(dir.path(), &profile).unwrap();
                assert_eq!(lines(dir.path()).is_empty(), ok, "{}", path.display());
            }
        }
    }
}
