//! Loadout parsing, org → workspace → task precedence, and the exported JSON Schema.

use loadout::schema::{HookEvent, McpServer, NetProfile, PolicyPreset};
use loadout::{Layer, Loadout, LoadoutError, MergeError, json_schema, merge};

fn layer(name: &str) -> Loadout {
    let path = format!("{}/tests/fixtures/{name}.yaml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    Loadout::from_yaml(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn every_key_parses_and_roundtrips() {
    let org = layer("org");
    assert_eq!(org.harness.as_deref(), Some("omp"));
    assert_eq!(org.harnesses.len(), 3);
    assert_eq!(org.skills.len(), 2);
    assert!(matches!(
        org.mcp_servers["fleet"],
        Some(McpServer::Http { .. })
    ));
    assert!(matches!(
        org.mcp_servers["docs"],
        Some(McpServer::Stdio { .. })
    ));
    assert_eq!(
        org.commands["review"]
            .as_ref()
            .unwrap()
            .argument_hint
            .as_deref(),
        Some("<base>")
    );
    assert!(org.prompts.contains_key("bug"));
    assert_eq!(
        org.subagents["reviewer"].as_ref().unwrap().tools,
        ["Read", "Grep"]
    );
    assert_eq!(
        org.hooks["fmt"].as_ref().unwrap().event,
        HookEvent::PostToolUse
    );
    assert!(org.harness_plugins.contains_key("claude") && org.harness_plugins.contains_key("pi"));
    let net = org.network.as_ref().unwrap();
    assert_eq!(net.profile, Some(NetProfile::Public));
    assert_eq!(net.allow.as_ref().unwrap().len(), 4);
    let pol = org.policy.as_ref().unwrap();
    assert_eq!(pol.preset, Some(PolicyPreset::AutoRead));
    assert!(pol.locked);
    org.validate().unwrap();
    // YAML out and back in gives the same value.
    assert_eq!(Loadout::from_yaml(&org.to_yaml()).unwrap(), org);
}

#[test]
fn org_workspace_task_precedence() {
    let (org, ws, task) = (layer("org"), layer("workspace"), layer("task"));
    let m = merge(&[
        (Layer::Org, &org),
        (Layer::Workspace, &ws),
        (Layer::Task, &task),
    ])
    .unwrap();

    // Scalars: the last layer that sets one wins.
    assert_eq!(m.harness.as_deref(), Some("omp"));
    let only_two = merge(&[(Layer::Org, &org), (Layer::Workspace, &ws)]).unwrap();
    assert_eq!(only_two.harness.as_deref(), Some("claude"));

    // Named entries: replaced whole, removed by null, added.
    assert!(!m.harnesses.contains_key("opencode"));
    assert_eq!(m.harnesses.len(), 2);
    let planning = m.skills["planning"].as_ref().unwrap();
    assert_eq!(planning.path.as_deref(), Some(".agents/skills/planning"));
    assert!(
        planning.git.is_none() && planning.rev.is_none(),
        "entries are replaced, not deep-merged"
    );
    assert!(m.skills.contains_key("house-style"));
    assert_eq!(m.mcp_servers.len(), 3);
    assert!(m.hooks.is_empty());
    assert_eq!(m.commands.len(), 2);
    let reviewer = m.subagents["reviewer"].as_ref().unwrap();
    assert_eq!(reviewer.prompt, "Be strict.");
    assert!(reviewer.tools.is_empty() && reviewer.model_hint.is_none());

    // env: by key, null removes.
    assert_eq!(m.env.get("RUST_BACKTRACE"), Some(&Some("1".into())));
    assert!(!m.env.contains_key("CI"));
    assert_eq!(m.env.get("TASK_ID"), Some(&Some("t-42".into())));

    // network: fields override, lists replace (the workspace tightened the allowlist).
    let net = m.network.as_ref().unwrap();
    assert_eq!(net.profile, Some(NetProfile::Public));
    assert_eq!(net.allow.as_deref(), Some(&["github.com".to_string()][..]));
    assert_eq!(
        net.deny.as_deref(),
        Some(&["gist.github.com".to_string()][..])
    );
    assert!(net.locked);

    // plugins passed through untouched.
    assert_eq!(m.harness_plugins, org.harness_plugins);

    // No nulls are left in the result.
    let json = serde_json::to_string(&m).unwrap();
    assert!(!json.contains("null"), "{json}");
}

#[test]
fn locked_sections_refuse_later_changes() {
    let org = layer("org");
    let ws = Loadout::from_yaml("policy: { preset: auto-all }").unwrap();
    let err = merge(&[(Layer::Org, &org), (Layer::Workspace, &ws)]).unwrap_err();
    assert_eq!(
        err,
        MergeError::Locked {
            section: "policy",
            layer: Layer::Workspace,
            locked_by: Layer::Org
        }
    );
    assert!(err.to_string().contains("org layer locked"));

    let ws = layer("workspace");
    let task = Loadout::from_yaml("network: { allow: ['*'] }").unwrap();
    let err = merge(&[
        (Layer::Org, &org),
        (Layer::Workspace, &ws),
        (Layer::Task, &task),
    ])
    .unwrap_err();
    assert!(matches!(
        err,
        MergeError::Locked {
            section: "network",
            layer: Layer::Task,
            locked_by: Layer::Workspace
        }
    ));
}

#[test]
fn layers_must_be_in_order() {
    let a = Loadout::default();
    assert!(matches!(
        merge(&[(Layer::Task, &a), (Layer::Org, &a)]),
        Err(MergeError::Order { .. })
    ));
    assert!(matches!(
        merge(&[(Layer::Org, &a), (Layer::Org, &a)]),
        Err(MergeError::Order { .. })
    ));
    // A layer alone is merged and validated: the task fixture names a harness only the
    // org layer defines, so on its own it fails.
    merge(&[(Layer::Task, &layer("task"))]).unwrap_err();
    merge(&[(Layer::Task, &Loadout::from_yaml("env: { A: b }").unwrap())]).unwrap();
}

#[test]
fn invalid_loadouts_are_rejected() {
    // Typos are errors, not ignored keys.
    assert!(matches!(
        Loadout::from_yaml("skils: {}"),
        Err(LoadoutError::Parse(_))
    ));
    assert!(matches!(
        Loadout::from_yaml("version: 2"),
        Err(LoadoutError::Invalid(_))
    ));
    for bad in [
        "harness: nope",
        "harnesses: { x: { registry: a, command: b } }",
        "harnesses: { x: {} }",
        "skills: { x: { path: a, git: b } }",
        "skills: { x: { path: a, rev: main } }",
        "commands: { 'has space': { prompt: x } }",
        "commands: { '../evil': { prompt: x } }",
    ] {
        let l = Loadout::from_yaml(bad).unwrap_or_else(|e| panic!("{bad}: {e}"));
        assert!(l.validate().is_err(), "{bad} validated");
        assert!(
            matches!(merge(&[(Layer::Org, &l)]), Err(MergeError::Invalid(_))),
            "{bad}"
        );
    }
    assert!(Loadout::from_yaml("mcp_servers: { x: { type: ftp, url: a } }").is_err());
    assert!(Loadout::from_yaml("hooks: { x: { event: on_boot, command: a } }").is_err());
}

#[test]
fn the_json_schema_is_exported_and_current() {
    let schema = json_schema();
    let path = format!("{}/schema/loadout.schema.json", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("LOADOUT_UPDATE_SCHEMA").is_some() {
        let text = serde_json::to_string_pretty(&schema).unwrap() + "\n";
        std::fs::write(&path, &text).unwrap();
    }
    // Compared as JSON values: key order depends on whether some other crate in the
    // build turns on serde_json's preserve_order feature.
    let checked_in: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_default())
            .unwrap_or_default();
    assert!(
        checked_in == schema,
        "{path} is stale: run LOADOUT_UPDATE_SCHEMA=1 cargo test -p loadout --test merge"
    );
    let props = schema["properties"].as_object().unwrap();
    for key in [
        "version",
        "harness",
        "harnesses",
        "skills",
        "mcp_servers",
        "commands",
        "prompts",
        "subagents",
        "hooks",
        "harness_plugins",
        "network",
        "policy",
        "env",
    ] {
        assert!(props.contains_key(key), "schema lacks {key}");
    }
    assert_eq!(schema["additionalProperties"], false);
}
