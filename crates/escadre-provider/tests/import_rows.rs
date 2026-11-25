//! The import rows every listing shares (M7 spec §7.3, §7.4; DECISIONS 74, 80, 82, 85, 87, 94),
//! each with one case whose text looks like a secret: such text is never quoted.

use escadre_provider::kit::import::{
    NOT_SHOWN, RENAME_SERVER, SECRET_RULE_FIX, args_secret, bad_server_name, command_secret,
    command_warnings, credential_in_url, listed, push_once, quotable, quoted,
    secret_beside_references, secret_rule, server_name_row, url_has_credential,
};
use escadre_provider::{Diagnostic, Unsupported};

/// Fake tokens of the shapes DECISIONS 74 knows.
const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
const TOOL_SHAPED: &str = "sk-abcdefghijklmnopqrstu";

fn json(name: &str) -> String {
    serde_json::Value::from(name).to_string()
}

#[test]
fn quotes_text_only_when_it_doesnt_look_like_a_secret() {
    assert_eq!(quoted("theme"), Some("theme"));
    assert_eq!(
        quoted("/opt/homebrew/bin/npx"),
        Some("/opt/homebrew/bin/npx")
    );
    assert_eq!(quoted(TOKEN), None);
    assert_eq!(quoted(&format!("Bash(API_KEY={TOKEN} make)")), None);
}

#[test]
fn lists_the_keys_it_can_quote_and_says_when_it_left_one_out() {
    let hidden = format!(" {NOT_SHOWN}");
    assert_eq!(
        quotable(&["theme", "ui"]),
        ("theme, ui".to_string(), String::new())
    );
    assert_eq!(
        quotable(&["theme", TOKEN]),
        ("theme".to_string(), hidden.clone())
    );
    assert_eq!(listed(&["theme", "ui"]), ": theme, ui");
    assert_eq!(listed(&["theme", TOKEN]), format!(": theme{hidden}"));
    assert_eq!(listed(&[TOKEN]), hidden);
    assert_eq!(listed::<&str>(&[]), "");
    // A nested key is judged part by part (DECISIONS 94).
    let nested = format!("mcp.{TOKEN}");
    assert_eq!(
        listed(&["model.name", nested.as_str()]),
        format!(": model.name{hidden}")
    );
}

#[test]
fn refuses_a_server_name_that_isnt_a_tool_name_or_looks_like_a_secret() {
    let row = |shown: &str| {
        Unsupported::new(
            ".mcp.json",
            format!("has a server name Escadre can't use{shown}"),
        )
        .with_fix(RENAME_SERVER)
    };
    assert_eq!(bad_server_name(".mcp.json", "github", json), None);
    assert_eq!(
        bad_server_name(".mcp.json", "Git Hub", json),
        Some(row(": \"Git Hub\""))
    );
    assert_eq!(
        bad_server_name(".mcp.json", "web", json),
        Some(row(": \"web\""))
    );
    // A valid tool name that looks like a secret, and one that isn't valid either.
    for name in [TOOL_SHAPED, TOKEN] {
        assert_eq!(
            bad_server_name(".mcp.json", name, json),
            Some(row(&format!(" {NOT_SHOWN}"))),
            "{name}"
        );
    }
    assert_eq!(
        server_name_row(".codex/config.toml", "a\tb", |n| format!("<{n}>")).message,
        "has a server name Escadre can't use: <a\tb>"
    );
    assert_eq!(
        RENAME_SERVER,
        "rename it with lowercase letters, digits and dashes (not shell, files or web)"
    );
}

#[test]
fn refuses_a_rule_that_looks_like_a_secret_once() {
    let row = Unsupported::new(
        ".claude/settings.json",
        "has a rule that looks like it holds a secret, so it isn't shown",
    )
    .with_fix("if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now");
    assert_eq!(secret_rule(".claude/settings.json"), row);
    assert_eq!(row.fix.as_deref(), Some(SECRET_RULE_FIX));
    let mut rows = Vec::new();
    push_once(&mut rows, secret_rule(".claude/settings.json"));
    push_once(&mut rows, secret_rule(".claude/settings.json"));
    push_once(&mut rows, secret_rule(".mcp.json"));
    assert_eq!(rows.len(), 2);
}

#[test]
fn names_only_the_flag_of_a_secret_in_args() {
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        args_secret(
            ".mcp.json",
            "server github",
            "npx",
            &args(&["--api-key", TOKEN])
        ),
        Some(
            Unsupported::new(
                ".mcp.json",
                "server github keeps a secret in its args: --api-key"
            )
            .with_fix("pass it through an environment variable, then rerun escadre import")
        )
    );
    let hidden = args_secret(".mcp.json", "server github", "npx", &args(&[TOKEN])).unwrap();
    assert_eq!(
        hidden.message,
        "server github keeps a secret in its args: an argument"
    );
    assert_eq!(
        args_secret(
            ".mcp.json",
            "server github",
            "npx",
            &args(&["-y", "${TOKEN}"])
        ),
        None
    );
}

#[test]
fn warns_about_literal_args_and_an_absolute_command_never_quoting_a_secret_path() {
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let absolute = |message: &str| {
        Diagnostic::warning("import/absolute-command", message)
            .with_fix("use the command's name if it's on PATH")
    };
    let literal = Diagnostic::warning(
        "import/literal-value",
        "tools.github.args stays as text in escadre.yaml",
    )
    .with_fix("make it a variable if it's a secret");
    assert_eq!(
        command_warnings("github", "/opt/bin/npx", &args(&["-y"])),
        [
            literal,
            absolute(
                "tools.github.command is an absolute path (/opt/bin/npx), so it only works where that file exists"
            )
        ]
    );
    // DECISIONS 121: a command that looks secret gets `command_secret`'s row, never a warning.
    assert_eq!(
        command_warnings("github", &format!("/opt/{TOKEN}/npx"), &args(&["${A}"])),
        []
    );
    assert!(command_warnings("github", "npx", &[]).is_empty());
}

#[test]
fn refuses_a_secret_in_a_command() {
    let row = Unsupported::new(".mcp.json", "server github keeps a secret in its command")
        .with_fix("pass it through an environment variable, then rerun escadre import");
    let commands = [
        format!("/opt/{TOKEN}/npx"),
        format!("run-{TOKEN}"),
        format!("{{{TOKEN}}}"),
        format!("/opt/${{BIN}}/{TOKEN}"),
        format!("/opt/x%2F{TOKEN}"),
    ];
    for (i, command) in commands.iter().enumerate() {
        assert_eq!(
            command_secret(".mcp.json", "server github", command),
            Some(row.clone()),
            "case {i}"
        );
        assert_eq!(command_warnings("github", command, &[]), [], "case {i}");
    }
    for command in [
        "npx",
        "/opt/homebrew/bin/npx",
        "${HOME}/bin/npx",
        "uvx",
        "/opt/my%20tools/npx",
    ] {
        assert_eq!(
            command_secret(".mcp.json", "server github", command),
            None,
            "{command}"
        );
    }
}

#[test]
fn refuses_a_token_anywhere_in_an_argument() {
    let args = |list: &[String]| list.to_vec();
    let forms = [
        format!("x-{TOKEN}"),
        format!("--opt=x.{TOKEN}"),
        format!("{{{TOKEN}}}"),
        format!("--opt=${{X}}x.{TOKEN}"),
        // DECISIONS 127 (b): judged percent-decoded too.
        format!("x%3A{TOKEN}"),
        format!("x%2F{TOKEN}"),
        format!("x%252F{TOKEN}"),
    ];
    for (i, form) in forms.iter().enumerate() {
        let found = args_secret(
            ".mcp.json",
            "server github",
            "npx",
            &args(&["-y".to_string(), form.clone()]),
        );
        assert_eq!(
            found.map(|row| row.message),
            Some("server github keeps a secret in its args: an argument".to_string()),
            "case {i}"
        );
    }
    let ordinary = [
        "-y",
        "@modelcontextprotocol/server-github",
        "--token=${GITHUB_TOKEN}",
        "https://api.githubcopilot.com/mcp/",
        "--log-level=debug",
        "--name=a%20b",
        "100%",
    ]
    .map(String::from);
    assert_eq!(
        args_secret(".mcp.json", "server github", "npx", &ordinary),
        None
    );
}

#[test]
fn finds_a_token_in_a_url_s_path_query_or_fragment() {
    let urls = [
        format!("https://h.example.com/{TOKEN}/mcp"),
        format!("https://h.example.com/mcp#{TOKEN}"),
        format!("https://h.example.com/mcp?q=x.{TOKEN}"),
        format!("https://h.example.com/mcp?{TOKEN}"),
        format!("https://h.example.com/mcp?page=${{PAGE}}{TOKEN}"),
        format!("https://h.example.com/a-{TOKEN}"),
        // DECISIONS 127 (b): the host, and every part percent-decoded.
        format!("https://{TOKEN}.example.com/mcp"),
        format!("https://${{U}}@{TOKEN}.example.com/"),
        TOKEN.to_string(),
        format!("https://h.example.com/x%2F{TOKEN}"),
        format!("https://h.example.com/mcp?q=a%3D{TOKEN}"),
        format!("https://h.example.com/mcp#x%2F{TOKEN}"),
    ];
    for (i, url) in urls.iter().enumerate() {
        assert!(url_has_credential(url), "case {i}");
        assert_eq!(
            credential_in_url(".mcp.json", "server docs", url, "fix it").map(|row| row.message),
            Some("server docs has a credential in its url".to_string()),
            "case {i}"
        );
    }
    for url in [
        "https://api.githubcopilot.com/mcp/",
        "https://mcp.example.com/mcp?page=2#top",
        "https://${DOCS_HOST}/api/v3?team=${TEAM}",
        "https://mcp.example.com/v1/sse",
        "http://localhost:8080/mcp",
        "https://${DOCS_USER}@mcp.example.com:8443/mcp",
        "https://mcp.example.com/search?q=a%20b%3Dc&next=%2Fhome",
        "https://mcp.example.com/100%/mcp",
    ] {
        assert!(!url_has_credential(url), "{url}");
    }
}

#[test]
fn refuses_a_credential_in_a_url() {
    let fix = "move it to a header read from a variable, then rerun escadre import";
    assert_eq!(
        credential_in_url(
            ".codex/config.toml",
            "mcp_servers.docs",
            &format!("https://docs.example.com/mcp?api_key={TOKEN}"),
            fix
        ),
        Some(
            Unsupported::new(
                ".codex/config.toml",
                "mcp_servers.docs has a credential in its url"
            )
            .with_fix(fix)
        )
    );
    assert_eq!(
        credential_in_url(
            ".codex/config.toml",
            "mcp_servers.docs",
            "https://docs.example.com/mcp?api_key=${DOCS_KEY}",
            fix
        ),
        None
    );
}

#[test]
fn finds_a_literal_secret_beside_references_and_in_their_names() {
    for value in [
        "${GITHUB_TOKEN}",
        "Bearer ${GITHUB_TOKEN}",
        "https://${GITHUB_HOST}/api/v3",
        "${LOG_LEVEL:-debug}",
        "debug",
    ] {
        assert!(!secret_beside_references(value), "{value}");
    }
    for value in [
        format!("${{GITHUB_HOST}}{TOKEN}"),
        format!("{TOKEN} ${{X}}"),
        format!("${{X:-{TOKEN}}}"),
        format!("${{X:-${{{TOKEN}}}}}"),
        format!("${{{TOOL_SHAPED}}}"),
        TOKEN.to_string(),
    ] {
        assert!(secret_beside_references(&value), "{value}");
    }
}
