//! `AGENTS.md` for the UI folder: `assets/ui-AGENTS.md` (the prose and the worked examples) with
//! its tables filled from the embedded schemas and defaults (`ui/schema/`), so every key, token
//! and default it lists comes from one source of truth.

use serde_json::Value;

use super::{default_value, defaults, schema};

/// The template, kept in the repository.
pub const TEMPLATE: &str = include_str!("../../assets/ui-AGENTS.md");

/// What each colour token is for. A test holds this to the theme schema's token list.
pub const COLOUR_MEANINGS: &[(&str, &str)] = &[
    ("background", "the page"),
    ("foreground", "body text"),
    ("card", "cards and panels"),
    ("card-foreground", "text on cards"),
    ("popover", "menus, the palette, tooltips"),
    ("popover-foreground", "text in menus"),
    ("primary", "primary buttons"),
    ("primary-foreground", "text on primary buttons"),
    ("secondary", "secondary buttons"),
    ("secondary-foreground", "text on secondary buttons"),
    ("muted", "quiet backgrounds"),
    ("muted-foreground", "secondary text: subtitles, ages, hints"),
    ("accent", "hovered or selected rows"),
    ("accent-foreground", "text on hovered or selected rows"),
    ("destructive", "Deny, delete, Failed"),
    ("destructive-foreground", "text on destructive buttons"),
    ("border", "hairlines between things"),
    ("input", "input borders"),
    ("ring", "the keyboard focus ring"),
    ("chart-1", "chart series 1"),
    ("chart-2", "chart series 2"),
    ("chart-3", "chart series 3"),
    ("chart-4", "chart series 4"),
    ("chart-5", "chart series 5"),
    ("sidebar", "the sidebar"),
    ("sidebar-foreground", "text in the sidebar"),
    ("sidebar-primary", "primary items in the sidebar"),
    (
        "sidebar-primary-foreground",
        "text on sidebar primary items",
    ),
    ("sidebar-accent", "the selected sidebar row"),
    (
        "sidebar-accent-foreground",
        "text on the selected sidebar row",
    ),
    ("sidebar-border", "the sidebar's edge and dividers"),
    ("sidebar-ring", "focus ring in the sidebar"),
    ("border-strong", "stronger dividers"),
    ("subtle", "faint icons and rules (not text)"),
    ("raised", "raised surfaces: sheets, dialogs"),
    ("attention", "gold: you, and what waits for you"),
    ("attention-bg", "a gold wash behind what waits for you"),
    ("working", "Working: the running state"),
    ("done", "Done: finished work, added lines"),
    ("link", "links and file names that open"),
    ("diff-add", "added lines in a diff"),
    ("diff-del", "removed lines in a diff"),
    ("scrim", "the shade behind dialogs"),
];

/// What each shared token is for.
pub const SHARED_MEANINGS: &[(&str, &str)] = &[
    ("radius", "the base corner radius"),
    ("radius-sm", "small corners (pills, chips)"),
    ("radius-md", "medium corners (buttons, inputs)"),
    ("radius-lg", "large corners (cards)"),
    ("radius-xl", "extra large corners (sheets, dialogs)"),
    ("text-label", "labels and section headers"),
    ("text-meta", "meta text: ages, counts"),
    ("text-row", "row titles"),
    ("text-body", "messages and body text"),
    (
        "text-input",
        "the composer and inputs (16px keeps phones from zooming)",
    ),
    ("text-title", "screen titles"),
    ("text-display", "the largest headings"),
    ("font-sans", "the interface font"),
    ("font-mono", "code, paths and terminals"),
];

/// What each command id does.
pub const COMMAND_MEANINGS: &[(&str, &str)] = &[
    ("palette", "open the command palette"),
    ("search", "search sessions"),
    ("session.new", "start a new session"),
    ("session.approve", "approve what the session asks"),
    ("session.deny", "deny what the session asks"),
    ("session.interrupt", "stop the running turn"),
    ("session.next", "next session"),
    ("session.prev", "previous session"),
    ("needs-you.next", "next session that needs you"),
    ("needs-you.prev", "previous session that needs you"),
    ("sidebar.toggle", "show or hide the sidebar"),
    ("pane.toggle", "show or hide the second pane"),
    ("theme.toggle", "switch dark and light"),
    ("settings", "open settings"),
    ("help", "show the shortcuts"),
    ("sign-out", "sign out"),
];

fn code(value: &Value) -> String {
    match value {
        Value::Null => "—".into(),
        Value::String(s) => format!("`{s}`"),
        other => format!("`{other}`"),
    }
}

/// `#/$defs/x` inside the same schema.
fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    match node["$ref"].as_str().and_then(|r| r.strip_prefix("#/")) {
        Some(path) => root.pointer(&format!("/{path}")).unwrap_or(node),
        None => node,
    }
}

/// The values a schema node allows, in words.
fn allowed(root: &Value, node: &Value) -> String {
    let node = resolve(root, node);
    if let Some(options) = node["enum"].as_array() {
        return options.iter().map(code).collect::<Vec<_>>().join(" \\| ");
    }
    match node["type"].as_str() {
        Some(kind @ ("integer" | "number")) => {
            match (node["minimum"].as_f64(), node["maximum"].as_f64()) {
                (Some(min), Some(max)) => format!("{kind} {min}–{max}"),
                _ => kind.into(),
            }
        }
        Some("boolean") => "`true` \\| `false`".into(),
        Some("string") if node["pattern"].is_string() => "a name: `a-z`, `0-9`, `-`".into(),
        Some("array") => {
            let items = resolve(root, &node["items"]);
            if items["properties"].is_object() {
                let fields: Vec<String> = items["properties"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| format!("`{k}`: {}", allowed(root, v)))
                    .collect();
                format!("list of {{{}}}", fields.join(", "))
            } else {
                format!("list of {}", allowed(root, items))
            }
        }
        Some(other) => other.into(),
        None => String::new(),
    }
}

/// One row per leaf key of `node` (a JSON Schema object): key path, default, allowed, meaning.
fn rows(root: &Value, node: &Value, path: &str, defaults: &Value, out: &mut Vec<String>) {
    // A `$ref`'d property keeps its own description.
    let described = node["description"].as_str();
    let node = resolve(root, node);
    if let Some(properties) = node["properties"].as_object()
        && node["type"] == "object"
        && node["items"].is_null()
    {
        for (key, child) in properties {
            if key == "$schema" {
                continue;
            }
            let child_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            rows(root, child, &child_path, defaults, out);
        }
        return;
    }
    let pointer = format!("/{}", path.replace('.', "/"));
    let default = defaults.pointer(&pointer).cloned().unwrap_or(Value::Null);
    let default = match &default {
        Value::Array(_) | Value::Object(_) => format!("`{}`", default),
        other => code(other),
    };
    let description = described.or(node["description"].as_str()).unwrap_or("");
    out.push(format!(
        "| `{path}` | {default} | {} | {description} |",
        allowed(root, node)
    ));
}

fn key_table(schema_name: &str, defaults: &Value) -> String {
    let root = schema(schema_name);
    let mut out = vec![
        "| Key | Default | Allowed | Meaning |".to_owned(),
        "| --- | --- | --- | --- |".to_owned(),
    ];
    rows(&root, &root, "", defaults, &mut out);
    out.join("\n")
}

fn keys_table() -> String {
    let keys = default_value(defaults::KEYS);
    let mut out = vec![
        "| Command id | Default keys | What it does |".to_owned(),
        "| --- | --- | --- |".to_owned(),
    ];
    for (id, what) in COMMAND_MEANINGS {
        out.push(format!("| `{id}` | {} | {what} |", code(&keys[*id])));
    }
    out.join("\n")
}

fn colours_table() -> String {
    let theme = default_value(defaults::THEME);
    let mut out = vec![
        "| Token | Dark default | Light default | Meaning |".to_owned(),
        "| --- | --- | --- | --- |".to_owned(),
    ];
    for (token, what) in COLOUR_MEANINGS {
        out.push(format!(
            "| `{token}` | {} | {} | {what} |",
            code(&theme["cssVars"]["dark"][*token]),
            code(&theme["cssVars"]["light"][*token]),
        ));
    }
    out.join("\n")
}

fn shared_table() -> String {
    let theme = default_value(defaults::THEME);
    let mut out = vec![
        "| Token | Default | Meaning |".to_owned(),
        "| --- | --- | --- |".to_owned(),
    ];
    for (token, what) in SHARED_MEANINGS {
        out.push(format!(
            "| `{token}` | {} | {what} |",
            code(&theme["cssVars"]["theme"][*token])
        ));
    }
    out.join("\n")
}

/// `AGENTS.md`, with the schema URLs of `schema_base` (`https://<hub>/v1/ui/schema/`).
pub fn render(schema_base: &str) -> String {
    TEMPLATE
        .replace("{{SCHEMA_BASE}}", schema_base)
        .replace(
            "{{SETTINGS}}",
            &key_table("settings.json", &default_value(defaults::SETTINGS)),
        )
        .replace("{{KEYS}}", &keys_table())
        .replace("{{COLOURS}}", &colours_table())
        .replace("{{SHARED}}", &shared_table())
        .replace(
            "{{LAYOUT}}",
            &key_table("layout.json", &default_value(defaults::LAYOUT)),
        )
}

/// The worked examples of the template: (title, [(file, text)]).
pub fn examples() -> Vec<(String, Vec<(String, String)>)> {
    let mut examples: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut file: Option<String> = None;
    let mut lines = TEMPLATE.lines();
    while let Some(line) = lines.next() {
        if let Some(title) = line
            .strip_prefix("<!-- example: ")
            .and_then(|r| r.strip_suffix(" -->"))
        {
            examples.push((title.to_owned(), Vec::new()));
        } else if let Some(name) = line
            .strip_prefix("<!-- file: ")
            .and_then(|r| r.strip_suffix(" -->"))
        {
            file = Some(name.to_owned());
        } else if line == "```json"
            && let Some(name) = file.take()
        {
            let body: Vec<&str> = lines.by_ref().take_while(|l| *l != "```").collect();
            if let Some((_, files)) = examples.last_mut() {
                files.push((name, body.join("\n") + "\n"));
            }
        }
    }
    examples
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uiconfig::{check, files};

    fn names(table: &[(&str, &str)]) -> Vec<String> {
        table.iter().map(|(k, _)| (*k).to_owned()).collect()
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn every_token_and_command_has_a_meaning() {
        let theme = schema("theme.json");
        assert_eq!(
            names(COLOUR_MEANINGS),
            strings(&theme["$defs"]["colourToken"]["enum"])
        );
        assert_eq!(
            names(SHARED_MEANINGS),
            strings(&theme["$defs"]["shared"]["propertyNames"]["anyOf"][1]["enum"])
        );
        let keys = schema("keys.json");
        assert_eq!(
            names(COMMAND_MEANINGS),
            strings(&keys["$defs"]["commandId"]["anyOf"][0]["enum"])
        );
    }

    #[test]
    fn the_rendered_file_lists_every_key_and_default() {
        let text = render("https://hub.example.com/v1/ui/schema/");
        assert!(!text.contains("{{"), "a placeholder is left");
        assert!(text.contains("https://hub.example.com/v1/ui/schema/theme.json"));
        // Every token with both defaults, every settings and layout key.
        assert!(text.contains("| `attention` | `#e2b340` | `#855900` |"));
        assert!(text.contains("| `radius` | `8px` |"));
        assert!(text.contains("| `palette` | `mod+k` |"));
        assert!(text.contains("| `theme.toggle` | — |"));
        for key in [
            "appearance",
            "theme",
            "layout",
            "density",
            "fontScale",
            "sounds",
            "times",
            "view",
        ] {
            assert!(text.contains(&format!("| `{key}` |")), "settings {key}");
        }
        for key in [
            "sidebar.width",
            "sidebar.minWidth",
            "sidebar.maxWidth",
            "sidebar.sections",
            "sidebar.row",
            "home.groups",
            "home.row",
            "wideFrom",
            "panes.second",
            "panes.split",
        ] {
            assert!(text.contains(&format!("| `{key}` |")), "layout {key}");
        }
        assert!(text.contains("| `sidebar.width` | `260` | integer 160–600 |"));
    }

    #[test]
    fn every_worked_example_passes_the_check() {
        let examples = examples();
        let titles: Vec<&str> = examples.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            titles,
            [
                "hide Machines",
                "make Needs you red",
                "warmer dark theme",
                "put the age before the title"
            ]
        );
        for (title, written) in examples {
            let dir = tempfile::tempdir().unwrap();
            files::init(dir.path(), false, crate::uiconfig::PUBLIC_SCHEMA_BASE).unwrap();
            let before = files::assemble(dir.path()).unwrap().profile;
            for (file, text) in &written {
                std::fs::write(dir.path().join(file), text).unwrap();
            }
            let bundle = files::assemble(dir.path()).unwrap();
            let problems = check::local(&bundle);
            assert!(problems.is_empty(), "{title}: {problems:#?}");
            assert_ne!(bundle.profile, before, "{title} changes something");
        }
    }
}
