//! Native tests of the UI profile: the check (each kind of problem, the contrast maths, secret
//! shapes, size), the schemas and the hand-written check agreeing, and the routes over the real
//! migrations (the HTTP surface is `tests/ui_profile.rs`).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::colour::{self, Rgba, contrast};
use super::secrets::looks_secret;
use super::validate::{self, Problem, check_value, is_keys};
use super::{MAX_PROFILE_BYTES, etag_matches};
use crate::auth::test_db::{Fake, T0, block_on, seed_org};

fn schema_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/schema")
}

fn read_json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The problems, sorted by path (the check reports them in document order).
fn problems(profile: Value) -> Vec<Problem> {
    let mut found = check_value(&profile);
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

fn paths(profile: Value) -> Vec<String> {
    problems(profile).into_iter().map(|p| p.path).collect()
}

fn ratio(a: &str, b: &str) -> f64 {
    contrast(colour::parse(a).expect("a"), colour::parse(b).expect("b"))
}

// ---- contrast maths --------------------------------------------------------------------------

#[test]
fn contrast_matches_known_wcag_pairs() {
    assert!((ratio("#000000", "#ffffff") - 21.0).abs() < 1e-9);
    assert!((ratio("#ffffff", "#ffffff") - 1.0).abs() < 1e-9);
    // #777 on white is the classic "just under AA" grey (4.48:1); #767676 just passes (4.54:1).
    assert!((ratio("#777777", "#ffffff") - 4.48).abs() < 0.01);
    assert!((ratio("#767676", "#ffffff") - 4.54).abs() < 0.01);
    // Order does not matter.
    assert_eq!(ratio("#0b0c0e", "#f3f3f4"), ratio("#f3f3f4", "#0b0c0e"));
    // Pure red on white is 4.0:1.
    assert!((ratio("#ff0000", "#ffffff") - 4.0).abs() < 0.01);
}

#[test]
fn colour_forms_read_to_the_same_srgb() {
    let red = colour::parse("#ff0000").unwrap();
    for form in [
        "#f00",
        "#ff0000ff",
        "rgb(255, 0, 0)",
        "rgb(255 0 0)",
        "rgba(255,0,0,1)",
        "rgb(100% 0% 0% / 1)",
        "hsl(0, 100%, 50%)",
        "hsl(360deg 100% 50%)",
        "HSL(0 100% 50%)",
    ] {
        let read = colour::parse(form).unwrap_or_else(|e| panic!("{form}: {e}"));
        assert!(
            (read.r - red.r).abs() < 1e-9 && read.g.abs() < 1e-9 && read.b.abs() < 1e-9,
            "{form} read as {read:?}"
        );
    }
    // oklch: white, black and sRGB red (oklch(0.628 0.2577 29.23)).
    let white = colour::parse("oklch(1 0 0)").unwrap();
    assert!((white.luminance() - 1.0).abs() < 1e-3);
    let black = colour::parse("oklch(0% 0 0)").unwrap();
    assert!(black.luminance() < 1e-6);
    let ok_red = colour::parse("oklch(0.62796 0.25768 29.23)").unwrap();
    assert!(
        (ok_red.r - 1.0).abs() < 0.01 && ok_red.g < 0.01 && ok_red.b < 0.01,
        "{ok_red:?}"
    );
    // Alpha, and drawing over a surface.
    let half = colour::parse("rgb(0 0 0 / 50%)").unwrap();
    assert!((half.a - 0.5).abs() < 1e-9);
    let grey = half.over(Rgba::WHITE);
    assert!((grey.r - 0.5).abs() < 1e-9);
    assert_eq!(colour::parse("#e8b46a1f").unwrap().hex(), "#e8b46a1f");
}

#[test]
fn unreadable_colours_are_refused_with_a_reason() {
    for bad in [
        "red",
        "#ff",
        "#ggg",
        "#ff00",
        "rgb(300 0 0)",
        "rgb(1 2)",
        "rgb(1 2 3",
        "lab(50 0 0)",
        "var(--x)",
        "hsl(0 100% 50% / 2)",
        "oklch(2 0 0)",
        "rgb(nan 0 0)",
    ] {
        let error = colour::parse(bad).expect_err(bad);
        assert!(!error.is_empty());
    }
}

// ---- the defaults and the schemas ------------------------------------------------------------

#[test]
fn the_default_theme_passes_its_own_floor_and_matches_the_standard() {
    let defaults = read_json(&schema_dir().join("defaults/theme.json"));
    assert_eq!(&defaults, super::default_theme());
    // The app's own theme (nsh.json "theme", ui/config/ui.ts) is the same document: the hub checks
    // a person's theme over exactly what the app draws.
    assert_eq!(
        defaults,
        read_json(&schema_dir().join("../theme.json")),
        "ui/schema/defaults/theme.json must be a copy of ui/theme.json"
    );
    // §4's table, by shadcn name.
    let dark = &defaults["cssVars"]["dark"];
    let light = &defaults["cssVars"]["light"];
    for (token, d, l) in [
        ("background", "#16181d", "#fbfaf7"),
        ("sidebar", "#16181d", "#fbfaf7"),
        ("raised", "#282a2e", "#e8e7e5"),
        ("border", "#323338", "#dddcda"),
        ("border-strong", "#494b4f", "#c3c3c2"),
        ("foreground", "#dcdcde", "#24262b"),
        ("muted-foreground", "#9d9da0", "#5a5b5e"),
        ("subtle", "#696a6e", "#a1a1a1"),
        ("primary", "#dcdcde", "#24262b"),
        ("primary-foreground", "#16181d", "#fbfaf7"),
        ("attention", "#e2b340", "#855900"),
        ("attention-bg", "#2e2b21", "#ede7d9"),
        ("working", "#dcdcde", "#24262b"),
        ("done", "#7bcb7f", "#256e2e"),
        ("link", "#7fb2ff", "#1f5fbf"),
        ("destructive", "#f27d7d", "#b32926"),
        ("diff-add", "#2a3c31", "#d9e4d7"),
        ("diff-del", "#422c30", "#efd9d6"),
        ("ring", "#e2b340", "#855900"),
    ] {
        assert_eq!(dark[token], d, "dark {token}");
        assert_eq!(light[token], l, "light {token}");
    }
    let profile = json!({ "version": 1, "themes": { "copy": defaults } });
    assert_eq!(problems(profile), vec![]);
    // §9: the lowest text pair of the defaults is 4.93:1 (light link on raised).
    assert!(ratio("#1f5fbf", "#e8e7e5") >= 4.9);
}

#[test]
fn every_default_file_checks_clean() {
    let dir = schema_dir().join("defaults");
    let profile = read_json(&dir.join("profile.json"));
    assert_eq!(problems(profile.clone()), vec![]);
    let full = json!({
        "version": 1,
        "settings": read_json(&dir.join("settings.json")),
        "keys": read_json(&dir.join("keys.json")),
        "themes": { "mine": read_json(&dir.join("theme.json")) },
        "layouts": { "main": read_json(&dir.join("layout.json")) },
        "commands": read_json(&dir.join("commands.json"))["commands"],
    });
    assert_eq!(problems(full), vec![]);
    // The default profile's settings are the default settings.
    assert_eq!(profile["settings"], read_json(&dir.join("settings.json")));
}

/// The enum of `$defs/<name>` (or at a pointer) in a schema file, as strings.
fn schema_enum(file: &str, pointer: &str) -> Vec<String> {
    let schema = read_json(&schema_dir().join(file));
    schema
        .pointer(pointer)
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("{file}#{pointer} is not an array"))
        .iter()
        .map(|v| v.as_str().expect("string").to_owned())
        .collect()
}

fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn the_hand_written_check_and_the_schemas_list_the_same_values() {
    use validate::*;
    assert_eq!(
        schema_enum("settings.json", "/properties/appearance/enum"),
        owned(APPEARANCES)
    );
    assert_eq!(
        schema_enum("settings.json", "/properties/density/enum"),
        owned(DENSITIES)
    );
    assert_eq!(
        schema_enum("settings.json", "/properties/times/enum"),
        owned(TIMES)
    );
    assert_eq!(
        schema_enum("settings.json", "/properties/view/enum"),
        owned(VIEWS)
    );
    assert_eq!(
        schema_enum("keys.json", "/$defs/commandId/anyOf/0/enum"),
        owned(COMMAND_IDS)
    );
    assert_eq!(
        schema_enum("theme.json", "/$defs/colourToken/enum"),
        owned(COLOUR_TOKENS)
    );
    assert_eq!(
        schema_enum("theme.json", "/$defs/shared/propertyNames/anyOf/1/enum"),
        owned(SHARED_TOKENS)
    );
    assert_eq!(
        schema_enum("layout.json", "/$defs/sectionId/enum"),
        owned(SECTION_IDS)
    );
    assert_eq!(
        schema_enum("layout.json", "/$defs/row/items/enum"),
        owned(ROW_FIELDS)
    );
    assert_eq!(
        schema_enum("layout.json", "/$defs/homeGroup/enum"),
        owned(HOME_GROUPS)
    );
    assert_eq!(
        schema_enum("layout.json", "/$defs/sessionMeta/enum"),
        owned(SESSION_META)
    );
    // The layout's keys: every one the schema has, the check takes (and no more).
    let layout = read_json(&schema_dir().join("layout.json"));
    let mut keys: Vec<String> = layout["properties"]
        .as_object()
        .expect("layout properties")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    let mut expected = owned(LAYOUT_KEYS);
    expected.sort();
    assert_eq!(keys, expected);
    assert_eq!(
        layout["properties"]["session"]["properties"]["meta"]["maxItems"],
        SESSION_META.len()
    );
    assert_eq!(
        schema_enum("layout.json", "/properties/panes/properties/second/enum"),
        owned(SECOND_PANES)
    );
    let profile = read_json(&schema_dir().join("profile.json"));
    assert_eq!(profile["properties"]["themes"]["maxProperties"], MAX_THEMES);
    assert_eq!(
        profile["properties"]["layouts"]["maxProperties"],
        MAX_LAYOUTS
    );
    assert_eq!(profile["properties"]["commands"]["maxItems"], MAX_COMMANDS);
    // Each schema's $id is where the hub serves it (scripts/hub-assets.sh copies ui/schema/*.json
    // to /v1/ui/schema/), and the profile's $refs name the others.
    for name in [
        "settings.json",
        "keys.json",
        "theme.json",
        "layout.json",
        "commands.json",
        "profile.json",
    ] {
        let parsed = read_json(&schema_dir().join(name));
        assert_eq!(
            parsed["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(
            parsed["$id"],
            format!("https://hub.howlerops.com/v1/ui/schema/{name}")
        );
    }
}

#[test]
fn the_key_grammar_matches_the_schema_pattern() {
    // The schema's pattern, read the same way by hand.
    for good in [
        "mod+k",
        "a",
        "g n",
        "mod+shift+p",
        "ctrl+alt+shift+meta+f12",
        "mod+\\",
        "mod+,",
        "shift+/",
        "escape",
        "mod+[ mod+]",
        "f1",
    ] {
        assert!(is_keys(good), "{good}");
    }
    for bad in [
        "",
        "Cmd+K",
        "mod+",
        "mod++",
        "a b c",
        "a  b",
        "hyper+k",
        "f13",
        "f0",
        "f01",
        "mod+ab",
        "mod+shift+ctrl+alt+meta+k",
        "mod+é",
    ] {
        assert!(!is_keys(bad), "{bad}");
    }
}

/// `ui/schema/fixtures/`: `valid/` passes both the schemas and the hub; `invalid-schema/` fails
/// both; `invalid-hub/` passes the schemas (a JSON Schema validator) but not the hub (contrast,
/// secrets, references, colours it cannot read).
#[test]
fn the_shared_fixtures_get_the_expected_answers() {
    let fixtures = schema_dir().join("fixtures");
    let mut seen = 0;
    for (kind, valid) in [
        ("valid", true),
        ("invalid-schema", false),
        ("invalid-hub", false),
    ] {
        let mut entries: Vec<_> = std::fs::read_dir(fixtures.join(kind))
            .expect("fixtures dir")
            .map(|entry| entry.expect("entry").path())
            .collect();
        entries.sort();
        for path in entries {
            let found = problems(read_json(&path));
            assert_eq!(found.is_empty(), valid, "{}: {found:#?}", path.display());
            seen += 1;
        }
    }
    assert!(seen >= 10);
}

// ---- each kind of problem --------------------------------------------------------------------

#[test]
fn structure_problems_name_the_path() {
    assert_eq!(paths(json!([])), [""]);
    assert_eq!(paths(json!({})), ["/version"]);
    assert_eq!(paths(json!({ "version": 2 })), ["/version"]);
    assert_eq!(paths(json!({ "version": 1, "colours": {} })), ["/colours"]);
    // UX-005: mods are code for the local hosts only; a profile never carries them.
    assert_eq!(
        paths(
            json!({ "version": 1, "mods": { "sidebar.row.trailing": { "timer": "export default () => 1;" } } })
        ),
        ["/mods"]
    );
    let found = paths(json!({
        "version": 1,
        "settings": { "appearance": "dim", "fontScale": 2, "sounds": "yes", "colour": 1 },
    }));
    assert_eq!(
        found,
        [
            "/settings/appearance",
            "/settings/colour",
            "/settings/fontScale",
            "/settings/sounds"
        ]
    );
    let found = paths(json!({
        "version": 1,
        "themes": { "Bad Name": { "cssVars": {} }, "x": {}, "default": { "cssVars": {} } },
    }));
    assert_eq!(
        found,
        ["/themes/Bad Name", "/themes/default", "/themes/x/cssVars"]
    );
    // A pointer escapes / and ~.
    let found = paths(json!({ "version": 1, "keys": { "a/b~c": "mod+k" } }));
    assert_eq!(found, ["/keys/a~1b~0c"]);
}

#[test]
fn theme_problems_name_the_token() {
    let found = problems(json!({
        "version": 1,
        "themes": { "t": { "cssVars": {
            "theme": { "radius": "8em", "font-mono": "url(x)", "bg": "#000" },
            "dark": { "attention": 5, "working": "teal", "radius": 8 },
            "dim": {}
        } } },
    }));
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|p| (p.path.as_str(), p.message.as_str()))
        .collect();
    let paths: Vec<&str> = found.iter().map(|(p, _)| *p).collect();
    assert_eq!(
        paths,
        [
            "/themes/t/cssVars/dark/attention",
            "/themes/t/cssVars/dark/radius",
            "/themes/t/cssVars/dark/working",
            "/themes/t/cssVars/dim",
            "/themes/t/cssVars/theme/bg",
            "/themes/t/cssVars/theme/font-mono",
            "/themes/t/cssVars/theme/radius",
        ]
    );
    assert!(found[0].1.contains("colour string"));
    assert!(found[4].1.contains("\"background\""), "{}", found[4].1);
}

#[test]
fn the_accessibility_floor_names_the_token_and_the_ratio() {
    let found = problems(json!({
        "version": 1,
        "themes": { "pale": { "cssVars": { "light": {
            "muted-foreground": "#777777",
            "ring": "#eeeeee"
        } } } },
    }));
    let muted: Vec<&Problem> = found
        .iter()
        .filter(|p| p.path == "/themes/pale/cssVars/light/muted-foreground")
        .collect();
    assert_eq!(muted.len(), 3, "{found:#?}");
    assert!(
        muted[0]
            .message
            .contains("muted-foreground (#777777) on background (#fbfaf7) is 4.29:1"),
        "{}",
        muted[0].message
    );
    assert!(muted[0].message.contains("at least 4.5:1"));
    let ring: Vec<&Problem> = found
        .iter()
        .filter(|p| p.path.ends_with("/light/ring"))
        .collect();
    assert_eq!(ring.len(), 3);
    assert!(ring[0].message.contains("focus ring needs at least 3:1"));
    // The dark appearance is untouched, so it has no problems.
    assert!(found.iter().all(|p| p.path.contains("/light/")));

    // A shared (cssVars.theme) colour counts in both appearances.
    let found = problems(json!({
        "version": 1,
        "themes": { "flat": { "cssVars": { "theme": { "attention": "#777777" } } } },
    }));
    assert!(found.iter().any(|p| p.path.ends_with("/dark/attention")));
    assert!(found.iter().any(|p| p.path.ends_with("/light/attention")));

    // A translucent pill background is drawn over the page first.
    let found = problems(json!({
        "version": 1,
        "themes": { "pill": { "cssVars": { "dark": { "attention-bg": "#e8b46aee" } } } },
    }));
    assert_eq!(
        found.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
        ["/themes/pill/cssVars/dark/attention"],
        "{found:#?}"
    );
    assert!(found[0].message.contains("on attention-bg"));
}

#[test]
fn needs_you_cannot_be_hidden() {
    let layout = |layout: Value| json!({ "version": 1, "layouts": { "main": layout } });
    assert_eq!(
        paths(layout(
            json!({ "sidebar": { "sections": [{ "id": "machines" }] } })
        )),
        ["/layouts/main/sidebar/sections"]
    );
    assert_eq!(
        paths(layout(
            json!({ "sidebar": { "sections": [{ "id": "needs-you", "visible": false }] } })
        )),
        ["/layouts/main/sidebar/sections/0/visible"]
    );
    // Collapsed and moved is fine.
    assert_eq!(
        paths(layout(json!({ "sidebar": { "sections": [
            { "id": "machines" }, { "id": "needs-you", "collapsed": true }
        ] } }))),
        Vec::<String>::new()
    );
    assert_eq!(
        paths(layout(json!({ "home": { "groups": [{ "id": "idle" }] } }))),
        ["/layouts/main/home/groups"]
    );
    // Twice, unknown, and a bad width.
    assert_eq!(
        paths(layout(json!({ "sidebar": {
            "sections": [{ "id": "needs-you" }, { "id": "needs-you" }, { "id": "inbox" }],
            "row": ["title", "title", "colour"],
            "width": 100
        } }))),
        [
            "/layouts/main/sidebar/row/1",
            "/layouts/main/sidebar/row/2",
            "/layouts/main/sidebar/sections/1/id",
            "/layouts/main/sidebar/sections/2/id",
            "/layouts/main/sidebar/width",
        ]
    );
}

#[test]
fn session_and_machine_layout_keys() {
    let layout = |layout: Value| json!({ "version": 1, "layouts": { "main": layout } });
    assert_eq!(
        paths(layout(json!({
            "session": { "meta": ["agent", "path"], "approvalSheet": false },
            "machine": { "row": ["title", "age", "branch"] }
        }))),
        Vec::<String>::new()
    );
    assert_eq!(
        paths(layout(json!({
            "session": { "meta": ["path", "path", "branch"], "approvalSheet": "yes", "tabs": 1 },
            "machine": { "row": ["colour"], "pill": true }
        }))),
        [
            "/layouts/main/machine/pill",
            "/layouts/main/machine/row/0",
            "/layouts/main/session/approvalSheet",
            "/layouts/main/session/meta/1",
            "/layouts/main/session/meta/2",
            "/layouts/main/session/tabs",
        ]
    );
}

#[test]
fn references_between_files_must_resolve() {
    let found = problems(json!({
        "version": 1,
        "settings": { "theme": "nope", "layout": "wide" },
        "keys": { "palette": "mod+k", "search": "mod+k", "command:gone": "mod+g" },
        "commands": [
            { "id": "go", "title": "Go", "run": { "sm": ["ui", "check"] } },
            { "id": "go", "title": "Go again", "run": { "prompt": "go", "session": "th_abc" } }
        ],
    }));
    let paths: Vec<&str> = found.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/commands/1/id",
            "/keys/command:gone",
            "/keys/search",
            "/settings/layout",
            "/settings/theme",
        ],
        "{found:#?}"
    );
    assert!(
        found[2]
            .message
            .contains("bound to both \"palette\" and \"search\"")
    );
}

#[test]
fn command_problems() {
    let found = paths(json!({
        "version": 1,
        "commands": [
            { "id": "a", "title": "A", "run": { "sm": [] } },
            { "id": "b", "title": "B", "run": { "prompt": "", "session": "elsewhere" } },
            { "id": "c", "title": "C", "run": { "shell": "rm -rf /" } },
            { "id": "d", "title": "D", "run": { "sm": ["x"], "prompt": "y" } },
            { "title": "E", "run": { "sm": [1] } },
            // `laelaps` is the same program as `sm` (UX-006c): either key, not both.
            { "id": "f", "title": "F", "run": { "laelaps": ["ui", "check"] } },
            { "id": "g", "title": "G", "run": { "laelaps": [] } },
            { "id": "h", "title": "H", "run": { "laelaps": ["x"], "sm": ["y"] } }
        ],
    }));
    assert_eq!(
        found,
        [
            "/commands/0/run/sm",
            "/commands/1/run/prompt",
            "/commands/1/run/session",
            "/commands/2/run",
            "/commands/3/run/prompt",
            "/commands/4/id",
            "/commands/4/run/sm/0",
            "/commands/6/run/laelaps",
            "/commands/7/run/sm",
        ]
    );
}

// ---- secrets ---------------------------------------------------------------------------------

#[test]
fn secret_shapes_are_refused() {
    for (secret, what) in [
        (
            "smt_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "Laelaps",
        ),
        ("use sst_a1b2c3d4e5f6a7b8c9d0 here", "Laelaps"),
        ("smt1.eyJhbGciOiJIUzI1NiJ9abc.c2lnbmF0dXJl0123", "Laelaps"),
        ("rt_9f8e7d6c5b4a39281706", "Laelaps"),
        ("Authorization: Bearer abcdefgh12345678", "bearer"),
        ("-----BEGIN OPENSSH PRIVATE KEY-----", "private key"),
        ("ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ012345", "API key"),
        ("AKIAIOSFODNN7EXAMPLE", "API key"),
        (
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
            "JSON Web Token",
        ),
        ("deadbeefdeadbeefdeadbeefdeadbeef", "hex"),
        ("dGhpcyBpcyBhIHNlY3JldCBrZXkgMTIzNDU2Nzg5MA==", "base64"),
        (
            "TOKEN=Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MEFCQ0RFRkdISUo",
            "base64",
        ),
    ] {
        let found = looks_secret(secret).unwrap_or_else(|| panic!("not caught: {secret}"));
        assert!(found.contains(what), "{secret}: {found}");
    }
    for fine in [
        "#e8b46a1f",
        "Run the tests and fix what fails.",
        "/Users/someone/projects/sprite-machine/crates/hub/src/uiprofile",
        "src_files_directory_listing",
        "sm_ui_reset_everything",
        "mod+shift+p",
        "oklch(0.8 0.15 60)",
        "Geist Mono, ui-monospace",
        "needs-you.next",
        "the bearer of good news",
        "a-very-long-kebab-case-command-identifier-x",
    ] {
        assert_eq!(looks_secret(fine), None, "{fine}");
    }
    // In a profile: the value and a key are both checked.
    let found = problems(json!({
        "version": 1,
        "commands": [{ "id": "x", "title": "X", "run": { "sm": ["login", "--token", "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ012345"] } }],
        "themes": { "deadbeefdeadbeefdeadbeefdeadbeef": { "cssVars": {} } },
    }));
    let paths: Vec<&str> = found.iter().map(|p| p.path.as_str()).collect();
    assert!(paths.contains(&"/commands/0/run/sm/2"), "{found:#?}");
    assert!(
        found
            .iter()
            .any(|p| p.path == "/themes/deadbeefdeadbeefdeadbeefdeadbeef"
                && p.message.contains("key looks like")),
        "{found:#?}"
    );
    assert!(
        found.iter().all(|p| !p.message.contains("ghp_")),
        "the secret is not echoed"
    );
}

// ---- size and parse --------------------------------------------------------------------------

#[test]
fn size_and_parse_errors() {
    let big = format!(
        "{{\"version\":1,\"commands\":[{{\"id\":\"a\",\"title\":\"A\",\"run\":{{\"prompt\":\"{}\"}}}}]}}",
        "x ".repeat(MAX_PROFILE_BYTES / 2)
    );
    let problems = validate::check(big.as_bytes()).expect_err("too large");
    assert_eq!(problems.len(), 1);
    assert!(problems[0].message.contains("256 KB"));
    let reply = super::check(big.as_bytes());
    assert_eq!(reply.status, 413);
    assert_eq!(reply.body.as_ref().unwrap()["error"], "too_large");

    let reply = super::check(b"{\"version\": 1,");
    assert_eq!(reply.status, 422);
    let body = reply.body.unwrap();
    assert_eq!(body["error"], "invalid_profile");
    assert_eq!(body["errors"][0]["path"], "");
    assert!(
        body["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("not JSON")
    );

    let reply = super::check(b"{\"version\": 1}");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body.unwrap(), json!({ "ok": true, "errors": [] }));
}

// ---- routes over the real migrations ---------------------------------------------------------

#[test]
fn etags_match_as_http_says() {
    assert!(etag_matches("\"abc\"", "abc"));
    assert!(etag_matches("W/\"abc\"", "abc"));
    assert!(etag_matches("\"x\", \"abc\"", "abc"));
    assert!(etag_matches("*", "abc"));
    assert!(!etag_matches("\"abd\"", "abc"));
}

#[test]
fn put_get_check_and_delete_keep_each_user_to_their_own_profile() {
    let db = Fake::new();
    let alice = seed_org(&db, "org_a", "usr_alice");
    let bob = seed_org(&db, "org_b", "usr_bob");

    // Nothing stored: 404, the client uses the defaults.
    let error = block_on(super::get(&db, &alice, None)).expect_err("404");
    assert_eq!(error.status, 404);

    let profile = read_json(&schema_dir().join("fixtures/valid/full.json"));
    let body = serde_json::to_vec_pretty(&profile).unwrap();
    let put = block_on(super::put(&db, &alice, &body, None, T0)).expect("put");
    assert_eq!(put.status, 200);
    let stored = put.body.clone().unwrap();
    assert_eq!(stored["version"], 1);
    assert_eq!(stored["updated_at_ms"], T0);
    let etag = put.etag.clone().unwrap();
    assert_eq!(stored["etag"], etag);
    assert_eq!(etag.len(), 32);

    let got = block_on(super::get(&db, &alice, None)).expect("get");
    assert_eq!(got.status, 200);
    assert_eq!(got.body.as_ref().unwrap()["profile"], profile);
    assert_eq!(got.etag.as_deref(), Some(etag.as_str()));
    // A matching If-None-Match is a 304 with no body.
    let not_modified =
        block_on(super::get(&db, &alice, Some(&format!("\"{etag}\"")))).expect("304");
    assert_eq!(not_modified.status, 304);
    assert!(not_modified.body.is_none());

    // Bob sees none of it.
    assert_eq!(
        block_on(super::get(&db, &bob, None))
            .expect_err("404")
            .status,
        404
    );

    // A second push bumps the version; If-Match with a stale etag is 412 and stores nothing.
    let next = serde_json::to_vec(&json!({ "version": 1, "settings": { "appearance": "light" } }))
        .unwrap();
    let error =
        block_on(super::put(&db, &alice, &next, Some("\"0000\""), T0 + 1)).expect_err("412");
    assert_eq!(error.status, 412);
    let second = block_on(super::put(
        &db,
        &alice,
        &next,
        Some(&format!("\"{etag}\"")),
        T0 + 2,
    ))
    .expect("put 2");
    assert_eq!(second.body.as_ref().unwrap()["version"], 2);
    assert_ne!(second.etag, Some(etag.clone()));
    // If-Match when there is no profile: 412.
    let error = block_on(super::put(&db, &bob, &next, Some("*"), T0)).expect_err("412");
    assert_eq!(error.status, 412);

    // A bad profile is a 422 with every problem, and the stored one stays.
    let bad = serde_json::to_vec(&json!({
        "version": 1,
        "layouts": { "main": { "home": { "groups": [] } } },
        "settings": { "density": "roomy" },
    }))
    .unwrap();
    let rejected = block_on(super::put(&db, &alice, &bad, None, T0 + 3)).expect("422 reply");
    assert_eq!(rejected.status, 422);
    let body = rejected.body.unwrap();
    assert_eq!(body["error"], "invalid_profile");
    assert_eq!(body["errors"].as_array().unwrap().len(), 2);
    assert!(body["message"].as_str().unwrap().contains("2 problems"));
    let still = block_on(super::get(&db, &alice, None)).expect("get");
    assert_eq!(still.body.unwrap()["version"], 2);

    // Reset: deleted, then 404; deleting again says false.
    let deleted = block_on(super::delete(&db, &alice)).expect("delete");
    assert_eq!(deleted.body.unwrap(), json!({ "deleted": true }));
    assert_eq!(
        block_on(super::get(&db, &alice, None))
            .expect_err("404")
            .status,
        404
    );
    let again = block_on(super::delete(&db, &alice)).expect("delete");
    assert_eq!(again.body.unwrap(), json!({ "deleted": false }));
    // After a reset the count starts again.
    let fresh = block_on(super::put(&db, &alice, &next, None, T0 + 4)).expect("put");
    assert_eq!(fresh.body.unwrap()["version"], 1);
}
