//! The profile check: the JSON Schemas in `ui/schema/` written out by hand (no JSON Schema
//! crate: the hub must stay small, see `mod.rs`), then what a schema cannot say: the
//! accessibility floor, Needs you, references between the files, and secrets.
//!
//! Every problem is collected (not just the first), each with a JSON Pointer to the value and a
//! sentence an agent can act on. `tests.rs` checks that the constants here and the schema files
//! agree, and runs the shared fixtures in `ui/schema/fixtures/`.

use serde_json::{Map, Value};

use super::colour::{self, Rgba};
use super::secrets::looks_secret;
use super::{DEFAULT_THEME, MAX_PROFILE_BYTES};

/// One thing wrong with a profile: where (a JSON Pointer, RFC 6901; `""` is the whole document)
/// and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

pub const APPEARANCES: &[&str] = &["system", "dark", "light"];
pub const DENSITIES: &[&str] = &["compact", "comfortable"];
pub const TIMES: &[&str] = &["relative", "absolute"];
pub const VIEWS: &[&str] = &["full", "focused"];
pub const COMMAND_IDS: &[&str] = &[
    "palette",
    "search",
    "session.new",
    "session.approve",
    "session.deny",
    "session.interrupt",
    "session.next",
    "session.prev",
    "needs-you.next",
    "needs-you.prev",
    "sidebar.toggle",
    "pane.toggle",
    "theme.toggle",
    "settings",
    "help",
    "sign-out",
];
pub const MODIFIERS: &[&str] = &["mod", "ctrl", "alt", "shift", "meta"];
pub const NAMED_KEYS: &[&str] = &[
    "enter",
    "escape",
    "tab",
    "space",
    "backspace",
    "delete",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
];
const PUNCTUATION_KEYS: &str = "[]\\;',./`=-";
pub const COLOUR_TOKENS: &[&str] = &[
    "background",
    "foreground",
    "card",
    "card-foreground",
    "popover",
    "popover-foreground",
    "primary",
    "primary-foreground",
    "secondary",
    "secondary-foreground",
    "muted",
    "muted-foreground",
    "accent",
    "accent-foreground",
    "destructive",
    "destructive-foreground",
    "border",
    "input",
    "ring",
    "chart-1",
    "chart-2",
    "chart-3",
    "chart-4",
    "chart-5",
    "sidebar",
    "sidebar-foreground",
    "sidebar-primary",
    "sidebar-primary-foreground",
    "sidebar-accent",
    "sidebar-accent-foreground",
    "sidebar-border",
    "sidebar-ring",
    "border-strong",
    "subtle",
    "raised",
    "attention",
    "attention-bg",
    "working",
    "done",
    "link",
    "diff-add",
    "diff-del",
    "scrim",
];
/// Sizes in px (`cssVars.theme` only); `LENGTH_TOKENS` then the fonts make [`SHARED_TOKENS`].
const LENGTH_TOKENS: &[&str] = &[
    "radius",
    "radius-sm",
    "radius-md",
    "radius-lg",
    "radius-xl",
    "text-label",
    "text-meta",
    "text-row",
    "text-body",
    "text-input",
    "text-title",
    "text-display",
];
pub const SHARED_TOKENS: &[&str] = &[
    "radius",
    "radius-sm",
    "radius-md",
    "radius-lg",
    "radius-xl",
    "text-label",
    "text-meta",
    "text-row",
    "text-body",
    "text-input",
    "text-title",
    "text-display",
    "font-sans",
    "font-mono",
];
pub const SECTION_IDS: &[&str] = &[
    "needs-you",
    "machines",
    "sessions",
    "pinned",
    "tasks",
    "flows",
];
pub const ROW_FIELDS: &[&str] = &[
    "status", "tile", "title", "subtitle", "machine", "age", "pill", "branch", "path", "agent",
];
pub const HOME_GROUPS: &[&str] = &["needs_you", "working", "idle", "done", "failed", "machines"];
/// What a session header's mono line can name (`session.meta`).
pub const SESSION_META: &[&str] = &["path", "machine", "agent"];
/// The keys of a layout (`layout.json`'s properties).
pub const LAYOUT_KEYS: &[&str] = &[
    "$schema", "sidebar", "home", "session", "machine", "wideFrom", "panes",
];
pub const SECOND_PANES: &[&str] = &["none", "diff", "files", "terminal", "tasks"];

pub const MAX_THEMES: usize = 16;
pub const MAX_LAYOUTS: usize = 8;
pub const MAX_COMMANDS: usize = 100;
pub const MAX_KEYS: usize = 200;

/// Text against the surfaces it sits on (WCAG AA body text).
pub const TEXT_RATIO: f64 = 4.5;
/// The focus ring against the surfaces (WCAG non-text contrast).
pub const RING_RATIO: f64 = 3.0;

/// Text tokens that must reach [`TEXT_RATIO`] on each of `background`, `sidebar` and `raised`
/// (§9: `fg`, `muted`, `attention`, `working`, `done`, `link` and `danger` on `bg`, `panel` and `raised`).
const TEXT_ON_SURFACES: &[&str] = &[
    "foreground",
    "muted-foreground",
    "attention",
    "working",
    "done",
    "link",
    "destructive",
];
const SURFACES: &[&str] = &["background", "sidebar", "raised"];
/// Further text-on-surface pairs at [`TEXT_RATIO`].
const TEXT_PAIRS: &[(&str, &str)] = &[
    ("card-foreground", "card"),
    ("popover-foreground", "popover"),
    ("sidebar-foreground", "sidebar"),
    ("sidebar-accent-foreground", "sidebar-accent"),
    ("secondary-foreground", "secondary"),
    ("accent-foreground", "accent"),
    ("primary-foreground", "primary"),
    ("attention", "attention-bg"),
    ("foreground", "diff-add"),
    ("foreground", "diff-del"),
];

/// The problems in a profile body (the raw bytes as sent), or the parsed profile.
pub fn check(bytes: &[u8]) -> Result<Value, Vec<Problem>> {
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err(vec![Problem {
            path: String::new(),
            message: format!(
                "the profile is {} bytes; the most the hub keeps is {MAX_PROFILE_BYTES} (256 KB): \
                 drop unused themes or layouts",
                bytes.len()
            ),
        }]);
    }
    let profile: Value = serde_json::from_slice(bytes).map_err(|error| {
        vec![Problem {
            path: String::new(),
            message: format!("the profile is not JSON: {error}"),
        }]
    })?;
    let problems = check_value(&profile);
    if problems.is_empty() {
        Ok(profile)
    } else {
        Err(problems)
    }
}

/// The problems in a parsed profile (empty when it is good).
pub fn check_value(profile: &Value) -> Vec<Problem> {
    let mut v = Checker::default();
    v.profile(profile);
    v.secrets("", profile);
    v.problems
}

#[derive(Default)]
struct Checker {
    problems: Vec<Problem>,
}

/// `path` + `/` + `key`, escaped as RFC 6901 says.
fn join(path: &str, key: &str) -> String {
    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

fn one_of(options: &[&str]) -> String {
    options
        .iter()
        .map(|o| format!("{o:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `^[a-z0-9][a-z0-9-]{0,max_rest}$`
pub fn is_slug(text: &str, max_rest: usize) -> bool {
    let mut bytes = text.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_lowercase() || b.is_ascii_digit())
        && text.len() <= max_rest + 1
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// One key chord: modifiers joined by `+`, then a key (keys.json `$defs/keys`).
fn is_chord(chord: &str) -> bool {
    let parts: Vec<&str> = chord.split('+').collect();
    let Some((key, modifiers)) = parts.split_last() else {
        return false;
    };
    modifiers.len() <= 4
        && modifiers.iter().all(|m| MODIFIERS.contains(m))
        && (NAMED_KEYS.contains(key)
            || is_function_key(key)
            || (key.len() == 1
                && key.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || PUNCTUATION_KEYS.as_bytes().contains(&b)
                })))
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|n| {
            (!n.starts_with('0'))
                .then(|| n.parse::<u8>().ok())
                .flatten()
        })
        .is_some_and(|n| (1..=12).contains(&n))
}

/// One or two chords separated by one space.
pub fn is_keys(text: &str) -> bool {
    let chords: Vec<&str> = text.split(' ').collect();
    text.chars().count() <= 64
        && (1..=2).contains(&chords.len())
        && chords.into_iter().all(is_chord)
}

/// A CSS font-family list: letters, digits, spaces, commas, quotes and dashes.
fn is_font_stack(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= 200
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ,'\"-".contains(&b))
}

/// `^[0-9]{1,2}(\.[0-9]+)?px$`
fn is_px(text: &str) -> bool {
    let Some(number) = text.strip_suffix("px") else {
        return false;
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    (1..=2).contains(&whole.len())
        && whole.bytes().all(|b| b.is_ascii_digit())
        && !fraction.is_empty()
        && fraction.bytes().all(|b| b.is_ascii_digit())
}

impl Checker {
    fn problem(&mut self, path: &str, message: impl Into<String>) {
        self.problems.push(Problem {
            path: path.to_owned(),
            message: message.into(),
        });
    }

    /// The object at `path`, with its keys limited to `allowed`; `None` (after a problem) when
    /// it is not an object.
    fn object<'a>(
        &mut self,
        path: &str,
        value: &'a Value,
        what: &str,
        allowed: &[&str],
    ) -> Option<&'a Map<String, Value>> {
        let Some(object) = value.as_object() else {
            self.problem(
                path,
                format!("{what} must be an object, not {}", kind(value)),
            );
            return None;
        };
        for key in object.keys() {
            if !allowed.contains(&key.as_str()) {
                self.problem(
                    &join(path, key),
                    format!("{what} has no key {key:?}; it has {}", one_of(allowed)),
                );
            }
        }
        Some(object)
    }

    fn schema_key(&mut self, path: &str, object: &Map<String, Value>) {
        if let Some(value) = object.get("$schema")
            && !value.as_str().is_some_and(|s| s.chars().count() <= 512)
        {
            self.problem(
                &join(path, "$schema"),
                "$schema must be a string of at most 512 characters",
            );
        }
    }

    fn enum_value(&mut self, path: &str, value: &Value, what: &str, options: &[&str]) {
        if !value.as_str().is_some_and(|s| options.contains(&s)) {
            self.problem(
                path,
                format!("{what} must be one of {}, not {value}", one_of(options)),
            );
        }
    }

    fn bool_value(&mut self, path: &str, value: &Value, what: &str) {
        if !value.is_boolean() {
            self.problem(path, format!("{what} must be true or false, not {value}"));
        }
    }

    fn number_in(&mut self, path: &str, value: &Value, what: &str, min: f64, max: f64) {
        if !value.as_f64().is_some_and(|n| n >= min && n <= max) {
            self.problem(
                path,
                format!("{what} must be a number from {min} to {max}, not {value}"),
            );
        }
    }

    fn profile(&mut self, profile: &Value) {
        let Some(object) = self.object(
            "",
            profile,
            "the profile",
            &[
                "$schema", "version", "settings", "keys", "themes", "layouts", "commands",
            ],
        ) else {
            return;
        };
        self.schema_key("", object);
        match object.get("version") {
            Some(version) if version.as_u64() == Some(1) => {}
            Some(version) => self.problem(
                "/version",
                format!("version must be 1 (the profile format this hub reads), not {version}"),
            ),
            None => self.problem("/version", "version is required: set it to 1"),
        }
        if let Some(settings) = object.get("settings") {
            self.settings("/settings", settings);
        }
        let mut theme_names: Vec<&str> = Vec::new();
        if let Some(themes) = object.get("themes")
            && let Some(themes) = self.named_map("/themes", themes, "themes", MAX_THEMES)
        {
            for (name, theme) in themes {
                if name == DEFAULT_THEME {
                    self.problem(
                        &join("/themes", name),
                        "\"default\" is the built-in theme and cannot be replaced: give yours another name",
                    );
                }
                theme_names.push(name.as_str());
                self.theme(&join("/themes", name), theme);
            }
        }
        let mut layout_names: Vec<&str> = Vec::new();
        if let Some(layouts) = object.get("layouts")
            && let Some(layouts) = self.named_map("/layouts", layouts, "layouts", MAX_LAYOUTS)
        {
            for (name, layout) in layouts {
                layout_names.push(name.as_str());
                self.layout(&join("/layouts", name), layout);
            }
        }
        let mut command_ids = Vec::new();
        if let Some(commands) = object.get("commands") {
            command_ids = self.commands("/commands", commands);
        }
        if let Some(keys) = object.get("keys") {
            self.keys("/keys", keys, &command_ids);
        }
        // What the settings name must be in the profile.
        if let Some(settings) = object.get("settings").and_then(Value::as_object) {
            if let Some(theme) = settings.get("theme").and_then(Value::as_str)
                && theme != DEFAULT_THEME
                && is_slug(theme, 39)
                && !theme_names.contains(&theme)
            {
                self.problem(
                    "/settings/theme",
                    format!(
                        "settings name the theme {theme:?}, which is not in themes: add themes/{theme}.json or use \"default\""
                    ),
                );
            }
            if let Some(layout) = settings.get("layout").and_then(Value::as_str)
                && layout != "main"
                && is_slug(layout, 39)
                && !layout_names.contains(&layout)
            {
                self.problem(
                    "/settings/layout",
                    format!(
                        "settings name the layout {layout:?}, which is not in layouts: add layouts/{layout}.json or use \"main\""
                    ),
                );
            }
        }
    }

    /// `themes` or `layouts`: file name → document.
    fn named_map<'a>(
        &mut self,
        path: &str,
        value: &'a Value,
        what: &str,
        max: usize,
    ) -> Option<&'a Map<String, Value>> {
        let Some(map) = value.as_object() else {
            self.problem(
                path,
                format!(
                    "{what} must be an object of name → file, not {}",
                    kind(value)
                ),
            );
            return None;
        };
        if map.len() > max {
            self.problem(
                path,
                format!("{what} has {} entries; the most is {max}", map.len()),
            );
        }
        for name in map.keys() {
            if !is_slug(name, 39) {
                self.problem(
                    &join(path, name),
                    format!(
                        "{name:?} is not a valid name: use 1–40 lower-case letters, digits and dashes, starting with a letter or digit"
                    ),
                );
            }
        }
        Some(map)
    }

    fn settings(&mut self, path: &str, value: &Value) {
        let Some(object) = self.object(
            path,
            value,
            "settings",
            &[
                "$schema",
                "appearance",
                "theme",
                "layout",
                "density",
                "fontScale",
                "sounds",
                "times",
                "view",
            ],
        ) else {
            return;
        };
        self.schema_key(path, object);
        for (key, value) in object {
            let at = join(path, key);
            match key.as_str() {
                "appearance" => self.enum_value(&at, value, "appearance", APPEARANCES),
                "density" => self.enum_value(&at, value, "density", DENSITIES),
                "times" => self.enum_value(&at, value, "times", TIMES),
                "view" => self.enum_value(&at, value, "view", VIEWS),
                "fontScale" => self.number_in(&at, value, "fontScale", 0.75, 1.5),
                "sounds" => self.bool_value(&at, value, "sounds"),
                "theme" | "layout" if !value.as_str().is_some_and(|s| is_slug(s, 39)) => {
                    self.problem(
                        &at,
                        format!(
                            "{key} must be a name (1–40 lower-case letters, digits and dashes), not {value}"
                        ),
                    );
                }
                _ => {}
            }
        }
    }

    fn keys(&mut self, path: &str, value: &Value, command_ids: &[String]) {
        let Some(object) = value.as_object() else {
            self.problem(
                path,
                format!(
                    "keys must be an object of command id → keys, not {}",
                    kind(value)
                ),
            );
            return;
        };
        self.schema_key(path, object);
        if object.len() > MAX_KEYS {
            self.problem(
                path,
                format!("keys has {} entries; the most is {MAX_KEYS}", object.len()),
            );
        }
        let mut bound: Vec<(&str, &str)> = Vec::new();
        for (command, keys) in object {
            if command == "$schema" {
                continue;
            }
            let at = join(path, command);
            match command.strip_prefix("command:") {
                Some(id) if is_slug(id, 63) => {
                    if !command_ids.iter().any(|known| known == id) {
                        self.problem(
                            &at,
                            format!(
                                "{command:?} names a palette command that is not in commands: add one with id {id:?} or remove this binding"
                            ),
                        );
                    }
                }
                _ if COMMAND_IDS.contains(&command.as_str()) => {}
                _ => {
                    self.problem(
                        &at,
                        format!(
                            "{command:?} is not a command: use one of {} or \"command:<id>\" for a palette entry",
                            one_of(COMMAND_IDS)
                        ),
                    );
                    continue;
                }
            }
            match keys {
                Value::Null => {}
                Value::String(text) if is_keys(text) => {
                    if let Some((_, other)) = bound.iter().find(|(keys, _)| *keys == text) {
                        self.problem(
                            &at,
                            format!(
                                "{text:?} is bound to both {other:?} and {command:?}: give one of them other keys"
                            ),
                        );
                    } else {
                        bound.push((text.as_str(), command.as_str()));
                    }
                }
                _ => self.problem(
                    &at,
                    format!(
                        "{keys} is not a key binding: write one or two chords such as \"mod+k\" or \"g n\" (modifiers {} joined by +, then a lower-case key), or null to unbind",
                        one_of(MODIFIERS)
                    ),
                ),
            }
        }
    }

    fn theme(&mut self, path: &str, value: &Value) {
        let Some(object) = self.object(path, value, "a theme", &["$schema", "cssVars"]) else {
            return;
        };
        self.schema_key(path, object);
        let vars_path = join(path, "cssVars");
        let Some(vars) = object.get("cssVars") else {
            self.problem(
                &vars_path,
                "a theme needs cssVars, with light, dark and theme sections (nsh's theme format)",
            );
            return;
        };
        let Some(vars) = self.object(&vars_path, vars, "cssVars", &["theme", "light", "dark"])
        else {
            return;
        };
        let mut readable = true;
        for (section, values) in vars {
            let at = join(&vars_path, section);
            let Some(values) = values.as_object() else {
                self.problem(
                    &at,
                    format!(
                        "cssVars.{section} must be an object of token → value, not {}",
                        kind(values)
                    ),
                );
                readable = false;
                continue;
            };
            for (token, value) in values {
                let token_at = join(&at, token);
                if section == "theme" && SHARED_TOKENS.contains(&token.as_str()) {
                    self.shared_token(&token_at, token, value);
                } else if COLOUR_TOKENS.contains(&token.as_str()) {
                    readable &= self.colour(&token_at, token, value);
                } else {
                    let also = if section == "theme" {
                        format!(", or {}", one_of(SHARED_TOKENS))
                    } else {
                        String::new()
                    };
                    self.problem(
                        &token_at,
                        format!(
                            "{token:?} is not a theme token: use one of {}{also}",
                            one_of(COLOUR_TOKENS)
                        ),
                    );
                }
            }
        }
        if readable {
            for appearance in ["light", "dark"] {
                self.contrast(&vars_path, vars, appearance);
            }
        }
    }

    fn shared_token(&mut self, path: &str, token: &str, value: &Value) {
        let length = LENGTH_TOKENS.contains(&token);
        let good = if length {
            match value {
                Value::Number(n) => n.as_f64().is_some_and(|n| (0.0..=64.0).contains(&n)),
                Value::String(s) => is_px(s),
                _ => false,
            }
        } else {
            value.as_str().is_some_and(is_font_stack)
        };
        if !good {
            let want = if length {
                "a number of px from 0 to 64 or a string such as \"8px\""
            } else {
                "a font-family list of names such as \"Geist, system-ui\" (no url() or functions)"
            };
            self.problem(path, format!("{token} must be {want}, not {value}"));
        }
    }

    /// `true` when the colour reads.
    fn colour(&mut self, path: &str, token: &str, value: &Value) -> bool {
        let Some(text) = value.as_str().filter(|s| s.chars().count() <= 64) else {
            self.problem(
                path,
                format!(
                    "{token} must be a colour string such as \"#e8b46a\", not {}",
                    kind(value)
                ),
            );
            return false;
        };
        match colour::parse(text) {
            Ok(_) => true,
            Err(why) => {
                self.problem(path, format!("{token}: {why}"));
                false
            }
        }
    }

    /// The accessibility floor (§11.5) for one appearance of a theme, over the defaults.
    fn contrast(&mut self, vars_path: &str, vars: &Map<String, Value>, appearance: &str) {
        let tokens = effective(vars, appearance);
        let Some(page) = tokens.get("background").copied() else {
            return;
        };
        let canvas = if appearance == "dark" {
            Rgba::BLACK
        } else {
            Rgba::WHITE
        };
        let page = page.over(canvas);
        let surface = |name: &str| tokens.get(name).map(|c| c.over(page));
        let section = join(vars_path, appearance);
        let mut pairs: Vec<(&str, &str, f64)> = Vec::new();
        for text in TEXT_ON_SURFACES {
            for on in SURFACES {
                pairs.push((text, on, TEXT_RATIO));
            }
        }
        for (text, on) in TEXT_PAIRS {
            pairs.push((text, on, TEXT_RATIO));
        }
        for on in SURFACES {
            pairs.push(("ring", on, RING_RATIO));
        }
        for (text, on, min) in pairs {
            let (Some(back), Some(front)) = (surface(on), tokens.get(text)) else {
                continue;
            };
            let front = front.over(back);
            let ratio = colour::contrast(front, back);
            if ratio < min {
                let what = if text == "ring" {
                    "the focus ring needs"
                } else {
                    "text needs"
                };
                self.problem(
                    &join(&section, text),
                    format!(
                        "{appearance}: {text} ({}) on {on} ({}) is {:.2}:1; {what} at least {min}:1. Make {text} {} or {on} {}",
                        front.hex(),
                        back.hex(),
                        (ratio * 100.0).floor() / 100.0,
                        if back.luminance() > 0.18 { "darker" } else { "lighter" },
                        if back.luminance() > 0.18 { "lighter" } else { "darker" },
                    ),
                );
            }
        }
    }

    fn layout(&mut self, path: &str, value: &Value) {
        let Some(object) = self.object(path, value, "a layout", LAYOUT_KEYS) else {
            return;
        };
        self.schema_key(path, object);
        if let Some(sidebar) = object.get("sidebar") {
            let at = join(path, "sidebar");
            if let Some(sidebar) = self.object(
                &at,
                sidebar,
                "sidebar",
                &["width", "minWidth", "maxWidth", "sections", "row"],
            ) {
                for key in ["width", "minWidth", "maxWidth"] {
                    if let Some(width) = sidebar.get(key)
                        && !width.as_u64().is_some_and(|w| (160..=600).contains(&w))
                    {
                        self.problem(
                            &join(&at, key),
                            format!("sidebar.{key} must be a whole number of points from 160 to 600, not {width}"),
                        );
                    }
                }
                if let Some(row) = sidebar.get("row") {
                    self.enum_list(&join(&at, "row"), row, "sidebar.row", ROW_FIELDS, 12);
                }
                if let Some(sections) = sidebar.get("sections") {
                    self.entries(
                        &join(&at, "sections"),
                        sections,
                        "sidebar.sections",
                        SECTION_IDS,
                        "needs-you",
                    );
                }
            }
        }
        if let Some(home) = object.get("home") {
            let at = join(path, "home");
            if let Some(home) = self.object(&at, home, "home", &["groups", "row"]) {
                if let Some(row) = home.get("row") {
                    self.enum_list(&join(&at, "row"), row, "home.row", ROW_FIELDS, 12);
                }
                if let Some(groups) = home.get("groups") {
                    self.entries(
                        &join(&at, "groups"),
                        groups,
                        "home.groups",
                        HOME_GROUPS,
                        "needs_you",
                    );
                }
            }
        }
        if let Some(session) = object.get("session") {
            let at = join(path, "session");
            if let Some(session) = self.object(&at, session, "session", &["meta", "approvalSheet"])
            {
                if let Some(meta) = session.get("meta") {
                    self.enum_list(&join(&at, "meta"), meta, "session.meta", SESSION_META, 3);
                }
                if let Some(sheet) = session.get("approvalSheet") {
                    self.bool_value(&join(&at, "approvalSheet"), sheet, "session.approvalSheet");
                }
            }
        }
        if let Some(machine) = object.get("machine") {
            let at = join(path, "machine");
            if let Some(machine) = self.object(&at, machine, "machine", &["row"])
                && let Some(row) = machine.get("row")
            {
                self.enum_list(&join(&at, "row"), row, "machine.row", ROW_FIELDS, 12);
            }
        }
        if let Some(wide) = object.get("wideFrom")
            && !wide.as_u64().is_some_and(|w| (480..=2000).contains(&w))
        {
            self.problem(
                &join(path, "wideFrom"),
                format!("wideFrom must be a whole number of points from 480 to 2000, not {wide}"),
            );
        }
        if let Some(panes) = object.get("panes") {
            let at = join(path, "panes");
            if let Some(panes) = self.object(&at, panes, "panes", &["second", "split"]) {
                if let Some(second) = panes.get("second") {
                    self.enum_value(&join(&at, "second"), second, "panes.second", SECOND_PANES);
                }
                if let Some(split) = panes.get("split") {
                    self.number_in(&join(&at, "split"), split, "panes.split", 0.2, 0.8);
                }
            }
        }
    }

    /// An array of distinct values from `options`; `None` after a problem with its shape.
    fn enum_list<'a>(
        &mut self,
        path: &str,
        value: &'a Value,
        what: &str,
        options: &[&str],
        max: usize,
    ) -> Option<Vec<&'a str>> {
        let Some(items) = value.as_array() else {
            self.problem(
                path,
                format!("{what} must be an array, not {}", kind(value)),
            );
            return None;
        };
        if items.len() > max {
            self.problem(
                path,
                format!("{what} has {} items; the most is {max}", items.len()),
            );
        }
        let mut seen = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let at = join(path, &index.to_string());
            match item.as_str() {
                Some(name) if options.contains(&name) => {
                    if seen.contains(&name) {
                        self.problem(&at, format!("{name:?} is listed twice in {what}"));
                    }
                    seen.push(name);
                }
                _ => self.problem(&at, format!("{item} is not one of {}", one_of(options))),
            }
        }
        Some(seen)
    }

    /// `sidebar.sections` or `home.groups`: `{id, visible?, collapsed?}` entries in order, ids
    /// from `ids`, each once, and `needs_you` listed and visible.
    fn entries(&mut self, path: &str, value: &Value, what: &str, ids: &[&str], needs_you: &str) {
        let Some(items) = value.as_array() else {
            self.problem(
                path,
                format!("{what} must be an array, not {}", kind(value)),
            );
            return;
        };
        if items.len() > 16 {
            self.problem(
                path,
                format!("{what} has {} items; the most is 16", items.len()),
            );
        }
        let flags: &[&str] = if needs_you == "needs-you" {
            &["id", "visible", "collapsed"]
        } else {
            &["id", "visible"]
        };
        let mut seen = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let item_at = join(path, &index.to_string());
            let Some(entry) = self.object(&item_at, item, what, flags) else {
                continue;
            };
            for flag in ["visible", "collapsed"] {
                if let Some(value) = entry.get(flag) {
                    self.bool_value(&join(&item_at, flag), value, flag);
                }
            }
            match entry.get("id").and_then(Value::as_str) {
                Some(id) if ids.contains(&id) => {
                    if seen.contains(&id) {
                        self.problem(
                            &join(&item_at, "id"),
                            format!("{id:?} is listed twice in {what}"),
                        );
                    }
                    seen.push(id);
                    if id == needs_you
                        && entry.get("visible").and_then(Value::as_bool) == Some(false)
                    {
                        self.problem(
                            &join(&item_at, "visible"),
                            "Needs you cannot be hidden: set visible to true (it may be moved, or collapsed in the sidebar)",
                        );
                    }
                }
                _ => self.problem(
                    &join(&item_at, "id"),
                    format!("each entry of {what} needs an id, one of {}", one_of(ids)),
                ),
            }
        }
        if !seen.contains(&needs_you) {
            self.problem(
                path,
                format!(
                    "{what} must list {{\"id\": \"{needs_you}\"}}: Needs you cannot be hidden (move it, but keep it)"
                ),
            );
        }
    }

    /// The palette entries; returns their ids.
    fn commands(&mut self, path: &str, value: &Value) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        let Some(items) = value.as_array() else {
            self.problem(
                path,
                format!(
                    "commands must be an array of palette entries, not {}",
                    kind(value)
                ),
            );
            return ids;
        };
        if items.len() > MAX_COMMANDS {
            self.problem(
                path,
                format!(
                    "commands has {} entries; the most is {MAX_COMMANDS}",
                    items.len()
                ),
            );
        }
        for (index, item) in items.iter().enumerate() {
            let at = join(path, &index.to_string());
            let Some(command) = self.object(&at, item, "a command", &["id", "title", "run"]) else {
                continue;
            };
            match command.get("id").and_then(Value::as_str) {
                Some(id) if is_slug(id, 63) => {
                    if ids.iter().any(|known| known == id) {
                        self.problem(
                            &join(&at, "id"),
                            format!("the command id {id:?} is used twice: ids must differ"),
                        );
                    } else {
                        ids.push(id.to_owned());
                    }
                }
                _ => self.problem(
                    &join(&at, "id"),
                    "a command needs an id: 1–64 lower-case letters, digits and dashes",
                ),
            }
            if !command
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| (1..=80).contains(&t.chars().count()))
            {
                self.problem(
                    &join(&at, "title"),
                    "a command needs a title of 1–80 characters (what the palette shows)",
                );
            }
            let run_at = join(&at, "run");
            match command.get("run") {
                None => self.problem(
                    &run_at,
                    "a command needs run: {\"laelaps\": [args]}, {\"sm\": [args]} or {\"prompt\": \"…\"}",
                ),
                Some(run) => self.run(&run_at, run),
            }
        }
        ids
    }

    fn run(&mut self, path: &str, value: &Value) {
        let Some(run) = value.as_object() else {
            self.problem(
                path,
                format!(
                    "run must be {{\"laelaps\": [args]}}, {{\"sm\": [args]}} or {{\"prompt\": \"…\"}}, not {}",
                    kind(value)
                ),
            );
            return;
        };
        // `laelaps` and `sm` are the same program (UX-006c): either key, not both.
        let program = ["laelaps", "sm"]
            .into_iter()
            .find(|name| run.contains_key(*name));
        if let Some(name) = program {
            self.object(path, value, "run", &[name]);
            let at = join(path, name);
            let args = run.get(name).and_then(Value::as_array);
            match args {
                Some(args) if (1..=32).contains(&args.len()) => {
                    for (index, arg) in args.iter().enumerate() {
                        if !arg.as_str().is_some_and(|a| a.chars().count() <= 256) {
                            self.problem(
                                &join(&at, &index.to_string()),
                                format!(
                                    "each {name} argument must be a string of at most 256 characters"
                                ),
                            );
                        }
                    }
                }
                _ => self.problem(
                    &at,
                    format!("{name} must be 1–32 arguments for `{name}`, e.g. [\"ui\", \"reset\"]"),
                ),
            }
        } else if run.contains_key("prompt") {
            self.object(path, value, "run", &["prompt", "session"]);
            if !run
                .get("prompt")
                .and_then(Value::as_str)
                .is_some_and(|p| (1..=4000).contains(&p.chars().count()))
            {
                self.problem(
                    &join(path, "prompt"),
                    "prompt must be a string of 1–4000 characters",
                );
            }
            if let Some(session) = run.get("session")
                && !session.as_str().is_some_and(is_session)
            {
                self.problem(
                    &join(path, "session"),
                    format!("session must be \"current\" or a session id (th_…), not {session}"),
                );
            }
        } else {
            self.problem(
                path,
                "run must have laelaps or sm (run a `laelaps` command) or prompt (send a prompt to a session)",
            );
        }
    }

    /// Every string, keys included, against the secret shapes.
    fn secrets(&mut self, path: &str, value: &Value) {
        match value {
            Value::String(text) => {
                if let Some(what) = looks_secret(text) {
                    self.problem(
                        path,
                        format!(
                            "this looks like {what}; a UI profile must not hold secrets (it syncs to every device you sign in on). Remove it"
                        ),
                    );
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.secrets(&join(path, &index.to_string()), item);
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    let at = join(path, key);
                    if let Some(what) = looks_secret(key) {
                        self.problem(
                            &at,
                            format!("this key looks like {what}; a UI profile must not hold secrets. Rename it"),
                        );
                    }
                    self.secrets(&at, item);
                }
            }
            _ => {}
        }
    }
}

/// `^(current|th_[A-Za-z0-9_-]{1,64})$`
fn is_session(text: &str) -> bool {
    text == "current"
        || text.strip_prefix("th_").is_some_and(|id| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

/// One appearance's colours: the defaults, then the theme's shared section, then its own.
fn effective(vars: &Map<String, Value>, appearance: &str) -> Palette {
    let mut out = Palette([None; COLOUR_TOKENS.len()]);
    let defaults = super::default_theme();
    let layers = [
        defaults
            .pointer(&format!("/cssVars/{appearance}"))
            .and_then(Value::as_object),
        vars.get("theme").and_then(Value::as_object),
        vars.get(appearance).and_then(Value::as_object),
    ];
    for layer in layers.into_iter().flatten() {
        for (token, value) in layer {
            if let Some(slot) = COLOUR_TOKENS.iter().position(|t| t == token)
                && let Some(colour) = value.as_str().and_then(|s| colour::parse(s).ok())
            {
                out.0[slot] = Some(colour);
            }
        }
    }
    out
}

/// A colour per [`COLOUR_TOKENS`] entry (a fixed array, not a map: the Worker stays smaller).
struct Palette([Option<Rgba>; COLOUR_TOKENS.len()]);

impl Palette {
    fn get(&self, token: &str) -> Option<&Rgba> {
        let slot = COLOUR_TOKENS.iter().position(|t| *t == token)?;
        self.0[slot].as_ref()
    }
}
