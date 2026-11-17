//! Adding to `escadre.yaml` as text (M7 spec §7.7.1, §13): comments and formatting stay, and
//! each result parsed back equals the old model plus exactly the new entries.

mod common;

use common::{fake, resolver, test_host, write_config};
use escadre_core::{
    Field, NewEntry, RawConfig, Section, add_entries, load_config, load_config_source,
    resolve_config, scalar,
};

fn parse(text: &str) -> RawConfig {
    let dir = write_config(text, &[]);
    let loaded = load_config(&dir.path().join("escadre.yaml"), "escadre.yaml");
    assert!(
        loaded.diagnostics.is_empty(),
        "{text}\n{:?}",
        loaded.diagnostics
    );
    loaded.config.unwrap().raw
}

fn s(v: &str) -> Field {
    Field::Scalar(v.into())
}

fn l(items: &[&str]) -> Field {
    Field::List(items.iter().map(|i| i.to_string()).collect())
}

fn reviewer() -> NewEntry {
    NewEntry {
        section: Section::Agents,
        name: "reviewer".into(),
        fields: vec![
            ("provider".into(), s("claude-code")),
            ("workspace".into(), s("~/agents/reviewer")),
            ("role".into(), s("./roles/reviewer.md")),
            ("tools".into(), l(&["github"])),
            (
                "rights".into(),
                Field::Map(vec![
                    ("allow".into(), l(&["files.read"])),
                    ("deny".into(), l(&["shell"])),
                ]),
            ),
        ],
    }
}

fn github() -> NewEntry {
    NewEntry {
        section: Section::Tools,
        name: "github".into(),
        fields: vec![
            ("command".into(), s("npx")),
            (
                "args".into(),
                l(&["-y", "@modelcontextprotocol/server-github"]),
            ),
            (
                "env".into(),
                Field::Map(vec![
                    ("GITHUB_PERSONAL_ACCESS_TOKEN".into(), s("${GITHUB_TOKEN}")),
                    ("LOG_LEVEL".into(), s("debug")),
                ]),
            ),
        ],
    }
}

/// `text` plus `entries`, checked against the parsed models.
fn added(text: &str, entries: &[NewEntry]) -> String {
    let out = add_entries(Some(text), entries, "escadre.yaml").unwrap();
    let (old, new) = (parse(text), parse(&out));
    let mut expected = old.clone();
    let alone = parse(&add_entries(Some("agents: {}\n"), entries, "escadre.yaml").unwrap());
    expected.tools.extend(alone.tools);
    expected.channels.extend(alone.channels);
    expected.agents.extend(alone.agents);
    assert_eq!(new, expected, "{out}");
    out
}

#[test]
fn starts_a_new_file_with_version_1() {
    assert_eq!(
        add_entries(None, &[github(), reviewer()], "escadre.yaml").unwrap(),
        "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n      LOG_LEVEL: debug\n\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n"
    );
}

#[test]
fn adds_after_the_last_entry_keeping_comments_and_indentation() {
    let text = "# Our agents.\nversion: 1\n\ntools:\n    # The docs server.\n    docs:\n        url: https://mcp.example.com/mcp\n\n    # nothing else yet\n\nagents:\n    helper:   # the first one\n        provider: codex\n        workspace: ./agents/helper\n        role: ./roles/helper.md\n\n    # keep this comment\n";
    assert_eq!(
        added(text, &[github(), reviewer()]),
        "# Our agents.\nversion: 1\n\ntools:\n    # The docs server.\n    docs:\n        url: https://mcp.example.com/mcp\n    github:\n        command: npx\n        args: [-y, \"@modelcontextprotocol/server-github\"]\n        env:\n            GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n            LOG_LEVEL: debug\n\n    # nothing else yet\n\nagents:\n    helper:   # the first one\n        provider: codex\n        workspace: ./agents/helper\n        role: ./roles/helper.md\n    reviewer:\n        provider: claude-code\n        workspace: ~/agents/reviewer\n        role: ./roles/reviewer.md\n        tools: [github]\n        rights:\n            allow: [files.read]\n            deny: [shell]\n\n    # keep this comment\n"
    );
}

#[test]
fn adds_missing_sections_at_their_place_in_the_root_order() {
    let text = "version: 1\n# The agents.\nagents:\n  helper:\n    provider: codex\n    workspace: ./w\n    role: ./r.md\n";
    let channel = NewEntry {
        section: Section::Channels,
        name: "support".into(),
        fields: vec![
            ("type".into(), s("slack")),
            ("token".into(), s("${SUPPORT_SLACK_BOT_TOKEN}")),
            ("app_token".into(), s("${SUPPORT_SLACK_APP_TOKEN}")),
            ("users".into(), l(&["U024BE7LH"])),
        ],
    };
    assert_eq!(
        added(text, &[github(), channel]),
        "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n      LOG_LEVEL: debug\n\nchannels:\n  support:\n    type: slack\n    token: ${SUPPORT_SLACK_BOT_TOKEN}\n    app_token: ${SUPPORT_SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n\n# The agents.\nagents:\n  helper:\n    provider: codex\n    workspace: ./w\n    role: ./r.md\n"
    );
    assert_eq!(
        added("agents: {}  # none yet\n", &[reviewer()]),
        "agents:  # none yet\n  reviewer:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n"
    );
    assert_eq!(
        added("version: 1\nagents: {}\n", &[reviewer()]),
        "version: 1\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n"
    );
}

#[test]
fn keeps_line_endings_and_a_byte_order_mark() {
    let text = "\u{feff}version: 1\r\nagents:\r\n  helper:\r\n    provider: codex\r\n    workspace: ./w\r\n    role: ./r.md\r\n";
    let entry = NewEntry {
        section: Section::Agents,
        name: "docs".into(),
        fields: vec![
            ("provider".into(), s("hermes")),
            ("role".into(), s("./d.md")),
        ],
    };
    assert_eq!(
        added(text, std::slice::from_ref(&entry)),
        "\u{feff}version: 1\r\nagents:\r\n  helper:\r\n    provider: codex\r\n    workspace: ./w\r\n    role: ./r.md\r\n  docs:\r\n    provider: hermes\r\n    role: ./d.md\r\n"
    );
    // Each line keeps its own ending; new lines take the ending of the line they follow.
    let helper = "  helper:\n    provider: codex\n    workspace: ./w\n    role: ./r.md\n";
    let docs = "  docs:\n    provider: hermes\n    role: ./d.md\n";
    assert_eq!(
        added(
            &format!("version: 1\r\nagents:\n{helper}"),
            std::slice::from_ref(&entry)
        ),
        format!("version: 1\r\nagents:\n{helper}{docs}")
    );
    let crlf = |t: &str| t.replace('\n', "\r\n");
    assert_eq!(
        added(
            &format!("version: 1\nagents:\r\n{}", crlf(helper)),
            std::slice::from_ref(&entry)
        ),
        format!("version: 1\nagents:\r\n{}{}", crlf(helper), crlf(docs))
    );
    // A file without a final newline keeps it that way.
    assert_eq!(
        added(
            &format!("agents:\n{helper}# end"),
            std::slice::from_ref(&entry)
        ),
        format!("agents:\n{helper}{docs}# end")
    );
    assert_eq!(
        added(&format!("agents:\n{}", helper.trim_end()), &[entry]),
        format!("agents:\n{helper}{}", docs.trim_end())
    );
    assert_eq!(
        added("agents: {}", &[github()]),
        "tools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n      LOG_LEVEL: debug\n\nagents: {}"
    );
}

#[test]
fn refuses_to_edit_where_it_cant_do_it_safely() {
    let refused = |text: &str, code: &str, message: &str, fix: &str| {
        let d = add_entries(Some(text), &[reviewer()], "escadre.yaml").unwrap_err();
        assert_eq!(
            (d.code.as_str(), d.message.as_str(), d.fix.as_deref()),
            (code, message, Some(fix)),
            "{text}"
        );
        assert_eq!(d.path, vec!["agents".into()]);
    };
    let move_it = "move that entry up so it isn't the last one";
    let remove = "remove them from escadre.yaml";
    let base = "agents:\n  helper:\n    provider: codex\n    workspace: ./w\n";
    refused(
        &format!("{base}    role: |\n      ./r.md\n"),
        "import/cant-edit",
        "can't add to agents after a block scalar",
        move_it,
    );
    // A tab separates the value too.
    refused(
        &format!("{base}    role:\t|+\n      ./r.md\n"),
        "import/cant-edit",
        "can't add to agents after a block scalar",
        move_it,
    );
    refused(
        &format!("{base}    role: ./r.md\n    skills: [\n      ./skills/a,\n      ./skills/b]\n"),
        "import/cant-edit",
        "can't add to agents after a multi-line value",
        move_it,
    );
    refused(
        "agents:\n\thelper:\n\t\tprovider: codex\n",
        "import/cant-edit",
        "can't add to agents where tabs indent",
        remove,
    );
    refused(
        &format!("---\n{base}    role: ./r.md\n"),
        "import/cant-edit",
        "can't add to agents in a file with document markers",
        remove,
    );
    refused(
        "agents:\n  helper: &base\n    provider: codex\n    role: ./r.md\n  other: *base\n",
        "import/cant-edit",
        "can't add to agents where anchors or aliases are used",
        remove,
    );
    refused(
        "agents: {{}}\n",
        "import/flow-style",
        "escadre.yaml writes agents in flow style, so import can't add to it",
        "rewrite agents as a block mapping",
    );
    refused(
        "agents: {helper: {provider: codex, role: ./r.md}}\n",
        "import/flow-style",
        "escadre.yaml writes agents in flow style, so import can't add to it",
        "rewrite agents as a block mapping",
    );
    // A block scalar that is a list item, last.
    refused(
        &format!("{base}    role: ./r.md\n    skills:\n      - |+\n        x\n\n\n"),
        "import/cant-edit",
        "can't add to agents after a block scalar",
        move_it,
    );
    // A section holding a scalar (M1 refuses such a file before import gets here).
    for text in ["agents: ~\n", "agents: null\n"] {
        refused(
            text,
            "import/cant-edit",
            "can't add to agents after a multi-line value",
            move_it,
        );
    }
    // A block scalar that isn't last is fine: moving it up is the fix.
    added(
        "tools:\n  docs:\n    url: https://x.example.com\nagents:\n  helper:\n    provider: codex\n    role: ./r.md\n",
        &[reviewer()],
    );
    added(
        "agents:\n  helper:\n    provider: codex\n    role: |\n      ./r.md\n  other:\n    provider: codex\n    role: ./o.md\n",
        &[reviewer()],
    );
}

#[test]
fn writes_scalars_plain_only_when_they_read_back_the_same() {
    for (value, plain) in [
        ("claude-code", "claude-code"),
        ("./roles/a.md", "./roles/a.md"),
        ("~/agents/x", "~/agents/x"),
        ("${GITHUB_TOKEN}", "${GITHUB_TOKEN}"),
        ("Bearer ${DOCS_TOKEN}", "\"Bearer ${DOCS_TOKEN}\""),
        ("yes", "\"yes\""),
        ("Off", "\"Off\""),
        ("~", "\"~\""),
        ("12", "\"12\""),
        ("1.5e3", "\"1.5e3\""),
        ("0x1F", "\"0x1F\""),
        ("@scope/pkg", "\"@scope/pkg\""),
        ("a b", "\"a b\""),
        ("", "\"\""),
        ("-", "\"-\""),
        ("-y", "-y"),
    ] {
        assert_eq!(scalar(value, false), plain, "{value}");
        // Read back as a value and as a list item, it is the same text.
        let text = format!(
            "agents: {{}}\ntools:\n  t:\n    command: {}\n    args: [{}]\n",
            scalar(value, false),
            scalar(value, true)
        );
        let tool = &parse(&text).tools["t"];
        assert_eq!(
            (tool.command.as_deref(), tool.args.as_deref()),
            (Some(value), Some([value.to_string()].as_slice())),
            "{text}"
        );
    }
    assert_eq!(scalar("${GITHUB_TOKEN}", true), "\"${GITHUB_TOKEN}\"");
    assert_eq!(scalar("-", true), "\"-\"");
}

#[test]
fn checks_a_config_before_its_files_exist() {
    let dir = write_config("agents: {}\n", &[]);
    let text = "agents:\n  reviewer:\n    provider: fake\n    workspace: ./ws\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n";
    let loaded = load_config_source(text, &dir.path().join("escadre.yaml"), "escadre.yaml");
    let mut config = loaded.config.unwrap();
    let providers = resolver([fake().arc()]);
    let missing = resolve_config(&config, &providers, &test_host());
    assert_eq!(missing.agents.len(), 0, "the role file isn't there yet");
    config
        .overlay
        .insert(dir.path().join("roles/reviewer.md"), "Review.\n".into());
    config.overlay.insert(
        dir.path().join("skills/code-review/SKILL.md"),
        "---\nname: code-review\n---\n".into(),
    );
    // Hidden entries are never read, and files sort by their path as a string, as on disk.
    let extra = [
        ("a/b.md", "b\n"),
        ("a-b/x.md", "x\n"),
        (".env", "hidden\n"),
        (".git/config", "hidden\n"),
        ("a/.DS_Store", "hidden\n"),
    ];
    for (path, content) in extra {
        let path = dir.path().join("skills/code-review").join(path);
        config.overlay.insert(path, content.into());
    }
    let resolution = resolve_config(&config, &providers, &test_host());
    assert_eq!(resolution.diagnostics, []);
    let agent = &resolution.agents[0].spec;
    assert_eq!(agent.role, "Review.\n");
    assert_eq!(agent.skills[0].name, "code-review");
    let paths: Vec<&str> = agent.skills[0]
        .files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(paths, ["SKILL.md", "a-b/x.md", "a/b.md"]);
    assert!(!dir.path().join("roles").exists(), "nothing written");
    assert!(!dir.path().join("skills").exists(), "nothing written");
    let on_disk = write_config(
        text,
        &[
            ("roles/reviewer.md", "Review.\n"),
            (
                "skills/code-review/SKILL.md",
                "---\nname: code-review\n---\n",
            ),
            ("skills/code-review/a/b.md", "b\n"),
            ("skills/code-review/a-b/x.md", "x\n"),
            ("skills/code-review/.env", "hidden\n"),
            ("skills/code-review/.git/config", "hidden\n"),
            ("skills/code-review/a/.DS_Store", "hidden\n"),
        ],
    );
    let written = load_config(&on_disk.path().join("escadre.yaml"), "escadre.yaml");
    let written = resolve_config(&written.config.unwrap(), &providers, &test_host());
    assert_eq!(
        written.agents[0].spec.skills, agent.skills,
        "the overlay reads like the disk"
    );
    let bom = load_config_source(
        "\u{feff}agents: {}\n",
        &dir.path().join("escadre.yaml"),
        "escadre.yaml",
    );
    assert!(
        bom.diagnostics.is_empty(),
        "a byte order mark reads like none"
    );
}

#[test]
fn writes_keys_plain_only_when_escadre_reads_them_back_the_same() {
    // Escadre reads YAML 1.2, so `on`, `yes` and `Y` are strings; `~`, `null`, `True` and
    // numbers aren't, and neither is a key a plain scalar can't hold.
    let cases = [
        ("on", "on"),
        ("yes", "yes"),
        ("off", "off"),
        ("no", "no"),
        ("Y", "Y"),
        ("GITHUB_TOKEN", "GITHUB_TOKEN"),
        ("X-Api-Key", "X-Api-Key"),
        ("-y", "-y"),
        ("~", "\"~\""),
        ("null", "\"null\""),
        ("True", "\"True\""),
        ("12", "\"12\""),
        ("1.0", "\"1.0\""),
        ("0x1F", "\"0x1F\""),
        (".inf", "\".inf\""),
        ("-", "\"-\""),
        ("a b", "\"a b\""),
        ("${X}", "\"${X}\""),
        ("", "\"\""),
    ];
    let env: Vec<(String, Field)> = cases.iter().map(|(k, _)| (k.to_string(), s("v"))).collect();
    let entry = NewEntry {
        section: Section::Tools,
        name: "on".into(),
        fields: vec![("env".into(), Field::Map(env))],
    };
    let text = add_entries(Some("agents: {}\n"), &[entry], "escadre.yaml").unwrap();
    let written: String = cases
        .iter()
        .map(|(_, key)| format!("      {key}: v\n"))
        .collect();
    assert_eq!(
        text,
        format!("tools:\n  on:\n    env:\n{written}\nagents: {{}}\n"),
        "{text}"
    );
    let raw = parse(&text);
    let keys: Vec<&str> = raw.tools["on"]
        .env
        .as_ref()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let expected: Vec<&str> = cases.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, expected);
}
