//! `escadre import` never shows a token-shaped name or key from a claude-code workspace
//! (DECISIONS 80, 94): each row ends with its fixed label and `NOT_SHOWN`, and the token reaches
//! neither stdout, stderr, `--json` nor `escadre.yaml`.

mod common;

use common::{Project, Tools, empty_project};
use serde_json::{Value, json};

const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
/// A fake token of a shape DECISIONS 74 knows.
const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
const HIDDEN: &str = "(it looks like it holds a secret, so it isn't shown)";
const KEEP_OUT: &str = "leave this agent out of Escadre for now if they restrict it; otherwise remove them, then rerun escadre import";

/// `~/agents/<name>`, trusted in `~/.claude.json`, with `CLAUDE.md`, `.mcp.json` and
/// `.claude/settings.json` (enabling `enabled`, plus `extra` at its top level).
fn workspace(p: &Project, mcp: Value, enabled: &[&str], extra: Value) {
    workspace_named(p, "reviewer", mcp, enabled, extra);
}

fn workspace_named(p: &Project, name: &str, mcp: Value, enabled: &[&str], extra: Value) {
    let home = p.home.path();
    let dir = home.join("agents").join(name);
    let claude = home.join(".claude.json");
    let mut projects: Value = std::fs::read_to_string(&claude)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "projects": {} }));
    projects["projects"][dir.to_string_lossy().as_ref()] = json!({});
    std::fs::write(&claude, projects.to_string()).unwrap();
    let mut settings = json!({
        "permissions": { "defaultMode": "default", "allow": ["Read"], "deny": ["Bash"] },
        "enabledMcpjsonServers": enabled,
    });
    if let (Some(settings), Some(extra)) = (settings.as_object_mut(), extra.as_object()) {
        settings.extend(extra.clone());
    }
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    std::fs::write(
        dir.join("CLAUDE.md"),
        format!("{HEADER}Review pull requests.\n"),
    )
    .unwrap();
    std::fs::write(dir.join(".mcp.json"), mcp.to_string()).unwrap();
    std::fs::write(dir.join(".claude/settings.json"), settings.to_string()).unwrap();
}

fn run(p: &Project, tools: &Tools, args: &[&str]) -> String {
    let out = p
        .escadre_with(tools)
        .arg("import")
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap()
}

/// The preview of `reviewer` shows `row` (`<label> <message>`, then its fix), and no run, `--json` or
/// `--yes` shows the token, as written or upper-cased, or writes it into `escadre.yaml`.
fn hides(mcp: Value, enabled: &[&str], extra: Value, row: &str, fix: &str) {
    let p = empty_project();
    hides_in(&p, mcp, enabled, extra, row, fix);
}

fn hides_in(p: &Project, mcp: Value, enabled: &[&str], extra: Value, row: &str, fix: &str) {
    hides_token(p, TOKEN, mcp, enabled, extra, row, fix);
}

/// [`hides_in`] for `token`.
fn hides_token(
    p: &Project,
    token: &str,
    mcp: Value,
    enabled: &[&str],
    extra: Value,
    row: &str,
    fix: &str,
) {
    let tools = Tools::new(&["claude"]);
    workspace(p, mcp, enabled, extra);
    // Named, the preview shows every row of the agent.
    let preview = run(p, &tools, &["reviewer"]);
    assert!(
        preview.contains(&format!("      {row}\n        → {fix}\n")),
        "{preview}"
    );
    let all = [
        preview,
        run(p, &tools, &["--json"]),
        run(p, &tools, &[]),
        run(p, &tools, &["reviewer", "--json"]),
        run(p, &tools, &["--yes"]),
        std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default(),
    ]
    .concat();
    for token in [token.to_string(), token.to_uppercase()] {
        assert!(!all.contains(&token), "{all}");
    }
    tools.assert_only_version();
}

fn stdio() -> Value {
    json!({ "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"] })
}

#[test]
fn hides_a_server_name_that_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { TOKEN: stdio() } }),
        &[TOKEN],
        json!({}),
        &format!(".mcp.json has a server name Escadre can't use {HIDDEN}"),
        "rename it with lowercase letters, digits and dashes (not shell, files or web)",
    );
}

#[test]
fn hides_the_servers_enabled_mcpjson_servers_should_list_when_one_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { TOKEN: stdio(), "github": stdio() } }),
        &["github"],
        json!({}),
        &format!(
            ".claude/settings.json should set enabledMcpjsonServers to the servers of .mcp.json in order {HIDDEN}"
        ),
        "set it to the names of the servers in .mcp.json, in order",
    );
}

#[test]
fn hides_a_secret_env_key_holding_a_literal_secret() {
    let key = format!("{TOKEN}_TOKEN");
    hides(
        json!({ "mcpServers": { "github": { "command": "npx", "env": { key: "literal-value-123" } } } }),
        &["github"],
        json!({}),
        &format!(".mcp.json server github keeps a secret in the file: env {HIDDEN}"),
        "rename that env key, then rerun escadre import",
    );
}

#[test]
fn hides_a_header_name_that_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { "docs": { "type": "http", "url": "https://mcp.example.com/mcp", "headers": { TOKEN: "${DOCS_TOKEN}" } } } }),
        &["docs"],
        json!({}),
        &format!(".mcp.json server docs keeps a secret in the file: header {HIDDEN}"),
        "rename that header, then rerun escadre import",
    );
}

/// DECISIONS 100: a token after a dot hides a server name...
#[test]
fn hides_a_dotted_server_name_that_looks_like_a_secret() {
    let name = format!("x.{TOKEN}");
    hides(
        json!({ "mcpServers": { name.clone(): stdio() } }),
        &[&name],
        json!({}),
        &format!(".mcp.json has a server name Escadre can't use {HIDDEN}"),
        "rename it with lowercase letters, digits and dashes (not shell, files or web)",
    );
}

/// ...the list enabledMcpjsonServers should hold...
#[test]
fn hides_the_servers_enabled_mcpjson_servers_should_list_when_one_has_a_dotted_token() {
    let name = format!("x.{TOKEN}");
    hides(
        json!({ "mcpServers": { name: stdio(), "github": stdio() } }),
        &["github"],
        json!({}),
        &format!(
            ".claude/settings.json should set enabledMcpjsonServers to the servers of .mcp.json in order {HIDDEN}"
        ),
        "set it to the names of the servers in .mcp.json, in order",
    );
}

/// ...a permission rule...
#[test]
fn hides_a_permission_rule_with_a_dotted_token() {
    hides(
        json!({ "mcpServers": { "github": stdio() } }),
        &["github"],
        json!({ "permissions": { "defaultMode": "default", "allow": ["Read"], "deny": ["Bash", format!("mcp__github__x.{TOKEN}")] } }),
        ".claude/settings.json has a rule that looks like it holds a secret, so it isn't shown",
        "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
    );
}

/// ...a defaultMode...
#[test]
fn hides_a_default_mode_with_a_dotted_token() {
    hides(
        json!({ "mcpServers": { "github": stdio() } }),
        &["github"],
        json!({ "permissions": { "defaultMode": format!("x.{TOKEN}"), "allow": ["Read"], "deny": ["Bash"] } }),
        &format!(".claude/settings.json sets permissions.defaultMode {HIDDEN}"),
        "set permissions.defaultMode to \"default\"",
    );
}

/// ...and a server type.
#[test]
fn hides_a_server_type_with_a_dotted_token() {
    hides(
        json!({ "mcpServers": { "docs": { "type": format!("x.{TOKEN}"), "url": "https://mcp.example.com/mcp" } } }),
        &["docs"],
        json!({}),
        &format!(".mcp.json server docs uses settings Escadre doesn't manage: type {HIDDEN}"),
        "remove them, then rerun escadre import",
    );
}

/// DECISIONS 99: a token after a dot in an env key is a secret-looking key too.
#[test]
fn hides_a_dotted_env_key_that_looks_like_a_secret() {
    let key = format!("X.{TOKEN}");
    hides(
        json!({ "mcpServers": { "github": { "command": "npx", "env": { key: "v" } } } }),
        &["github"],
        json!({}),
        &format!(".mcp.json server github keeps a secret in the file: env {HIDDEN}"),
        "rename that env key, then rerun escadre import",
    );
}

/// DECISIONS 99: the same for a header name.
#[test]
fn hides_a_dotted_header_name_that_looks_like_a_secret() {
    let header = format!("X.{TOKEN}");
    hides(
        json!({ "mcpServers": { "docs": { "type": "http", "url": "https://mcp.example.com/mcp", "headers": { header: "reviewers" } } } }),
        &["docs"],
        json!({}),
        &format!(".mcp.json server docs keeps a secret in the file: header {HIDDEN}"),
        "rename that header, then rerun escadre import",
    );
}

#[test]
fn never_writes_a_secret_env_key_with_a_short_literal_value_into_escadre_yaml() {
    hides(
        json!({ "mcpServers": { "github": { "command": "npx", "env": { TOKEN: "info" } } } }),
        &["github"],
        json!({}),
        &format!(".mcp.json server github keeps a secret in the file: env {HIDDEN}"),
        "rename that env key, then rerun escadre import",
    );
}

#[test]
fn never_writes_a_secret_env_key_reading_a_variable_into_escadre_yaml() {
    hides(
        json!({ "mcpServers": { "github": { "command": "npx", "env": { TOKEN: "${GITHUB_TOKEN}" } } } }),
        &["github"],
        json!({}),
        &format!(".mcp.json server github keeps a secret in the file: env {HIDDEN}"),
        "rename that env key, then rerun escadre import",
    );
}

#[test]
fn hides_a_top_level_key_of_mcp_json_that_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { "github": stdio() }, TOKEN: true }),
        &["github"],
        json!({}),
        &format!(".mcp.json holds settings Escadre doesn't manage {HIDDEN}"),
        KEEP_OUT,
    );
}

#[test]
fn hides_a_server_key_that_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { "github": { "command": "npx", TOKEN: 1 } } }),
        &["github"],
        json!({}),
        &format!(".mcp.json server github uses settings Escadre doesn't manage {HIDDEN}"),
        "remove them, then rerun escadre import",
    );
}

#[test]
fn hides_a_settings_key_that_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { "github": stdio() } }),
        &["github"],
        json!({ TOKEN: 1 }),
        &format!(".claude/settings.json holds settings Escadre doesn't manage {HIDDEN}"),
        KEEP_OUT,
    );
}

/// DECISIONS 95 (a): the name in `${NAME:-default}` is shown only when it doesn't look secret.
#[test]
fn hides_the_name_of_a_default_that_looks_like_a_secret() {
    hides(
        json!({ "mcpServers": { "github": { "command": "npx", "env": { "LOG": format!("${{{TOKEN}:-x}}") } } } }),
        &["github"],
        json!({}),
        ".mcp.json server github uses a default Escadre can't express: ${…:-…}",
        "drop the :- part",
    );
}

/// DECISIONS 95 (b): the core's `tool/bad-variable` never quotes a malformed reference that
/// looks like a secret.
#[test]
fn hides_a_malformed_variable_that_looks_like_a_secret() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    workspace(
        &p,
        json!({ "mcpServers": { "github": { "command": "npx", "env": { "LOG": format!("${{{TOKEN}}}") } } } }),
        &["github"],
        json!({}),
    );
    let all = [
        run(&p, &tools, &["reviewer"]),
        run(&p, &tools, &["--json"]),
        run(&p, &tools, &["--yes"]),
        std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default(),
    ]
    .concat();
    assert!(
        all.contains(&format!(
            "malformed variable in tools.github.env.LOG {HIDDEN}"
        )),
        "{all}"
    );
    for token in [TOKEN.to_string(), TOKEN.to_uppercase()] {
        assert!(!all.contains(&token), "{all}");
    }
}

/// A candidate that imports next to the blocked one: `--yes` writes `escadre.yaml`, which holds
/// the agent it imported and nothing of the token.
#[test]
fn writes_the_agents_it_can_import_and_nothing_of_the_one_it_hides() {
    let p = empty_project();
    // Another server name, so `reviewer`'s `github` would import too if its row went.
    workspace_named(
        &p,
        "helper",
        json!({ "mcpServers": { "docs": stdio() } }),
        &["docs"],
        json!({}),
    );
    hides_in(
        &p,
        json!({ "mcpServers": { "github": { "command": "npx", "env": { TOKEN: "${GITHUB_TOKEN}" } } } }),
        &["github"],
        json!({}),
        &format!(".mcp.json server github keeps a secret in the file: env {HIDDEN}"),
        "rename that env key, then rerun escadre import",
    );
    let yaml = std::fs::read_to_string(p.path("escadre.yaml")).unwrap();
    assert!(yaml.contains("  helper:\n"), "{yaml}");
    assert!(!yaml.contains("reviewer"), "{yaml}");
}

/// DECISIONS 100 (amended): a token whose known prefix holds a dot (`ya29.`) is found alone, inside a
/// rule, after `__` and after another dot.
#[test]
fn hides_a_rule_holding_a_token_whose_prefix_has_a_dot() {
    let token = "ya29.abcdefghijklmnopqrstuvwxyz0123456789";
    for rule in [
        format!("Bash({token})"),
        format!("mcp__github__{token}"),
        format!("mcp__github__x.{token}"),
        format!("WebFetch(domain:x.{token})"),
    ] {
        let p = empty_project();
        hides_token(
            &p,
            token,
            json!({ "mcpServers": { "github": stdio() } }),
            &["github"],
            json!({ "permissions": { "defaultMode": "default", "allow": ["Read"], "deny": ["Bash", rule] } }),
            ".claude/settings.json has a rule that looks like it holds a secret, so it isn't shown",
            "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
        );
    }
}

/// A flag whose name holds dots, inside a rule (`--app.db.password …`), is found before the dots
/// split it.
#[test]
fn hides_a_rule_passing_a_dotted_secret_flag() {
    let p = empty_project();
    hides_token(
        &p,
        "s3cretvalue",
        json!({ "mcpServers": { "github": stdio() } }),
        &["github"],
        json!({ "permissions": { "defaultMode": "default", "allow": ["Read"], "deny": ["Bash", "Bash(--app.db.password s3cretvalue)"] } }),
        ".claude/settings.json has a rule that looks like it holds a secret, so it isn't shown",
        "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
    );
}
