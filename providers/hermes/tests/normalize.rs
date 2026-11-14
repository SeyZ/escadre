//! Normal forms, for `import` only (M7 spec §3.5, §4): conformance rule 12 with a variant per
//! row, and what stays a difference: anything YAML 1.1 or 1.2 reads as other than a string, or
//! that would read otherwise inside `config.yaml`.

use escadre_hermes::Hermes;
use escadre_provider::testing::{Case, conformance};
use escadre_provider::{AgentSpec, BuiltinRight, Provider, Right, Rights, ToolSpec};
use indexmap::IndexMap;

fn agent() -> AgentSpec {
    AgentSpec {
        name: "support".into(),
        provider: "hermes".into(),
        model: Some("anthropic/claude-opus-4.6".into()),
        workspace: Some("/srv/support".into()),
        role: "Answer support questions.\n".into(),
        tools: vec![ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
            env: IndexMap::from([(
                "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                "${GITHUB_TOKEN}".to_string(),
            )]),
        }],
        rights: Rights {
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
            ..Rights::default()
        },
        ..AgentSpec::default()
    }
}

const P: &str = "file:/home/test/.hermes/profiles/support";

/// The rendered block with its sections reordered, other indentation, plain and single-quoted
/// strings, block and flow lists, and toolsets and platforms in another order.
const SETTINGS: &str = r#"mcp_servers:
    github:
        env:
            GITHUB_PERSONAL_ACCESS_TOKEN: '${GITHUB_TOKEN}'
        args:
          - -y
          - "@modelcontextprotocol/server-github"
        command: npx
platform_toolsets:
    signal: [send_message, cronjob, todo, skills, browser, tts, image_gen, vision, web, file]
    cli: [cronjob, todo, skills, image_gen, vision, browser, web, file]
    telegram: [file, web, vision, image_gen, tts, browser, skills, todo, cronjob, send_message]
    discord: [file, web, vision, image_gen, tts, browser, skills, todo, cronjob, send_message]
    whatsapp: [file, web, vision, image_gen, tts, browser, skills, todo, cronjob, send_message]
    slack: [file, web, vision, image_gen, tts, browser, skills, todo, cronjob, send_message]
terminal: {cwd: /srv/support}
model:
    default: anthropic/claude-opus-4.6
"#;

#[test]
fn passes_rule_12_with_a_variant_per_row() {
    conformance(
        &Hermes,
        &[Case::new("support", agent())
            .with_variant(format!("{P}/SOUL.md"), "Answer support questions.")
            .with_variant(format!("{P}/config.yaml#escadre:settings"), SETTINGS)
            .with_variant(
                format!("{P}/config.yaml#escadre:settings"),
                SETTINGS.replace('\n', "\r\n"),
            )],
    );
}

#[test]
fn keeps_what_the_model_doesnt_hold_as_a_difference() {
    let normalize = |text: &str| {
        Hermes
            .normalize(&format!("{P}/config.yaml#escadre:settings"), text)
            .unwrap()
    };
    for text in [
        "model:\n  default: x\n  provider: openrouter\n",
        "terminal:\n  cwd: /srv\n  backend: docker\n",
        "platform_toolsets:\n  cli: [file]\n",
        "skills:\n  external_dirs: [/a, /b]\n  disabled: [x]\n",
        "mcp_servers:\n  github:\n    command: npx\n    timeout: 30\n",
        "terminal:\n  cwd: 5\n",
        "model: {default: true}\n",
        "agent:\n  max_turns: 90\n",
        "model: [unclosed\n",
        "terminal:\n  cwd: on\n",
        "terminal:\n  cwd: 0777\n",
        "terminal:\n  cwd: -.inf\n",
        "terminal:\n  cwd: ~\n",
        "model: {}\n",
        "model:\n  default: a\nmodel:\n  default: b\n",
        "model: !!map {default: a}\n",
        "model:\n  default: !custom a\n",
        "model: &m {default: a}\n",
        "{model: {default: a}}\n",
        "  model:\n    default: a\n",
        "---\nmodel:\n  default: a\n",
        "model:\n  default: a\n---\nmodel:\n  default: b\n",
        "terminal:\n  cwd: /x # c\n...\n",
        "terminal:\n  cwd: /x\n... # end\n",
        "# c\u{fffe}\nterminal:\n  cwd: /srv\n",
        "terminal:\n  cwd: '/srv\u{ffff}x'\n",
    ] {
        assert_eq!(normalize(text), text, "{text}");
    }
    // Characters YAML 1.1 reads otherwise (line breaks) or refuses (controls), which M5 always
    // escapes: one per class.
    for c in [
        '\u{1}', '\u{7f}', '\u{85}', '\u{9b}', '\u{2028}', '\u{2029}', '\u{feff}',
    ] {
        for text in [
            format!("terminal:\n  cwd: \"/srv{c}x\"\n"),
            format!("terminal:\n  cwd: /srv{c}x\n"),
        ] {
            assert_eq!(normalize(&text), text, "{text:?}");
        }
    }
    assert_eq!(normalize(""), "", "an empty block is empty");
    assert_eq!(
        normalize("terminal:\n  cwd: '/srv/a'\n"),
        "terminal:\n  cwd: \"/srv/a\"\n",
        "a slash is written as it is, never as \\/"
    );
    assert_eq!(
        normalize("terminal: {cwd: /srv}\n"),
        "terminal:\n  cwd: \"/srv\"\n"
    );
    let env = format!("{P}/.env#escadre:channels.help");
    assert_eq!(
        Hermes.normalize(&env, "A=1\n").unwrap(),
        "A=1\n",
        "env blocks as they are"
    );
    let rendered =
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n";
    let soul = Hermes.normalize(&format!("{P}/SOUL.md"), &rendered.replace('\n', "\r\n"));
    assert_ne!(soul.unwrap(), rendered, "CRLF stays a difference");
    let skill = format!("{P}/escadre-skills/x/SOUL.md");
    assert_eq!(Hermes.normalize(&skill, " a\n\n").unwrap(), " a\n\n");
}
