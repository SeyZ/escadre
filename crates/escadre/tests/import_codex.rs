//! `import` end to end for `codex` (M7 spec §0, §13): an agent Escadre wrote from another
//! project imports with no change; reformatted, with exactly its formatting updates.

mod common;

use common::{Project, Tools, project_with};

/// A project whose config applies `helper` to `~/agents/helper`, then forgets it: what's left in
/// the home is byte for byte what Escadre renders, the trust table in `~/.codex/config.toml`
/// included.
fn written_elsewhere(tools: &Tools) -> Project {
    let p = project_with(
        "agents:\n  helper:\n    provider: codex\n    workspace: ~/agents/helper\n    role: ./reviewer.md\n    rights:\n      allow: [shell]\n      ask: [files.write]\n",
    );
    p.escadre_with(tools)
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    std::fs::remove_file(p.path("escadre.yaml")).unwrap();
    std::fs::remove_dir_all(p.path(".escadre")).unwrap();
    std::fs::remove_file(p.path("reviewer.md")).unwrap();
    p
}

#[test]
fn imports_a_codex_agent_it_wrote_and_plans_no_changes() {
    let tools = Tools::new(&["codex"]);
    let p = written_elsewhere(&tools);
    let trust = std::fs::read_to_string(p.home.path().join(".codex/config.toml")).unwrap();
    let out = p
        .escadre_with(&tools)
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  + helper  codex  ~/agents/helper\n      + allow  shell\n      + ask    files.write\n      + ask    web.fetch\n      + deny   web.search\n      + roles/helper.md\n\n  1 to import\n\n  ✓ helper  codex  imported\n\n  Done. 1 imported.\n"
    );
    assert_eq!(
        p.read("escadre.yaml"),
        "version: 1\n\nagents:\n  helper:\n    provider: codex\n    workspace: ~/agents/helper\n    role: ./roles/helper.md\n    rights:\n      allow: [shell]\n      ask: [files.write, web.fetch]\n      deny: [web.search]\n"
    );
    assert_eq!(p.read("roles/helper.md"), "Review pull requests.\n");
    assert_eq!(
        std::fs::read_to_string(p.home.path().join(".codex/config.toml")).unwrap(),
        trust,
        "import never touches the trust table"
    );
    let plan = p.escadre_with(&tools).arg("plan").output().unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert_eq!(
        p.escadre_with(&tools)
            .arg("drift")
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    tools.assert_only_version();
}

#[test]
fn imports_a_reformatted_codex_agent_with_its_formatting_updates() {
    let tools = Tools::new(&["codex"]);
    let p = written_elsewhere(&tools);
    let config = p.home.path().join("agents/helper/.codex/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace(" = ", "=")
            .replace("# Managed by Escadre. Edit escadre.yaml instead.\n\n", ""),
    )
    .unwrap();
    let out = p
        .escadre_with(&tools)
        .args(["import", "--yes"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert_eq!(
        stdout,
        "\n  + helper  codex  ~/agents/helper\n      + allow  shell\n      + ask    files.write\n      + ask    web.fetch\n      + deny   web.search\n      + roles/helper.md\n      ~ .codex/config.toml  (Escadre will rewrite its formatting on the next apply)\n\n  1 to import\n\n  ✓ helper  codex  imported\n\n  ~ helper  .codex/config.toml  (Escadre will rewrite its formatting on the next apply)\n\n  Done. 1 imported.\n"
    );
    let plan = p.escadre_with(&tools).arg("plan").output().unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  ~ helper  codex  update\n      ~ .codex/config.toml\n\n  1 to update\n"
    );
    assert_eq!(
        p.escadre_with(&tools)
            .arg("drift")
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    p.escadre_with(&tools)
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
    let plan = p.escadre_with(&tools).arg("plan").output().unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    tools.assert_only_version();
}

/// DECISIONS 95 (b): a malformed reference in a codex server's env that looks like a secret is
/// named by its place only, in the preview, in `--json` and after `--yes`.
#[test]
fn hides_a_malformed_variable_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let tools = Tools::new(&["codex"]);
    let p = written_elsewhere(&tools);
    let config = p.home.path().join("agents/helper/.codex/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        format!(
            "{text}\n[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ LOG = \"${{{token}}}\" }}\ndefault_tools_approval_mode = \"prompt\"\n"
        ),
    )
    .unwrap();
    let mut all = String::new();
    for args in [
        &["import", "helper"][..],
        &["import", "--json"],
        &["import", "--yes"],
    ] {
        let out = p.escadre_with(&tools).args(args).output().unwrap();
        all += &String::from_utf8(out.stdout).unwrap();
        all += &String::from_utf8(out.stderr).unwrap();
    }
    all += &std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default();
    assert!(
        all.contains(
            "malformed variable in tools.github.env.LOG (it looks like it holds a secret, so it isn't shown)"
        ),
        "{all}"
    );
    for part in [token, "abcdefghijklmnop"] {
        assert!(!all.contains(part), "{all}");
    }
    tools.assert_only_version();
}

/// DECISIONS 99: an env key or header name with a token after a dot is named by its place only,
/// in the preview, in `--json` and after `--yes`, and never reaches `escadre.yaml`.
#[test]
fn hides_a_dotted_env_key_or_header_name_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    for (server, row) in [
        (
            format!(
                "[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ \"X.{token}\" = \"v\" }}\ndefault_tools_approval_mode = \"prompt\"\n"
            ),
            "mcp_servers.github keeps a secret in the file: env (it looks like it holds a secret, so it isn't shown)",
        ),
        (
            format!(
                "[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nhttp_headers = {{ \"X.{token}\" = \"reviewers\" }}\ndefault_tools_approval_mode = \"prompt\"\n"
            ),
            "mcp_servers.docs keeps a secret in the file: http_headers (it looks like it holds a secret, so it isn't shown)",
        ),
        // DECISIONS 100: a server name, the variable bearer_token_env_var names, and a malformed
        // reference in a value.
        (
            format!(
                "[mcp_servers.\"x.{token}\"]\ncommand = \"npx\"\ndefault_tools_approval_mode = \"prompt\"\n"
            ),
            "has a server name Escadre can't use (it looks like it holds a secret, so it isn't shown)",
        ),
        (
            format!(
                "[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nbearer_token_env_var = \"X.{token}\"\ndefault_tools_approval_mode = \"prompt\"\n"
            ),
            "mcp_servers.docs keeps a secret in the file: bearer_token_env_var (it looks like it holds a secret, so it isn't shown)",
        ),
        (
            format!(
                "[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ GITHUB_URL = \"${{X.{token}}}\" }}\ndefault_tools_approval_mode = \"prompt\"\n"
            ),
            "malformed variable in tools.github.env.GITHUB_URL (it looks like it holds a secret, so it isn't shown)",
        ),
    ] {
        let tools = Tools::new(&["codex"]);
        let p = written_elsewhere(&tools);
        let config = p.home.path().join("agents/helper/.codex/config.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{text}\n{server}")).unwrap();
        let mut all = String::new();
        for args in [
            &["import", "helper"][..],
            &["import", "--json"],
            &["import", "--yes"],
        ] {
            let out = p.escadre_with(&tools).args(args).output().unwrap();
            all += &String::from_utf8(out.stdout).unwrap();
            all += &String::from_utf8(out.stderr).unwrap();
        }
        all += &std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default();
        assert!(all.contains(row), "{all}");
        for part in [token.to_string(), token.to_uppercase()] {
            assert!(!all.contains(&part), "{all}");
        }
        tools.assert_only_version();
    }
}

/// DECISIONS 100 (amended): a `ya29.` token after a dot in `disabled_tools` is a tool that looks
/// like it holds a secret.
#[test]
fn hides_a_disabled_tool_holding_a_token_whose_prefix_has_a_dot() {
    let token = "ya29.abcdefghijklmnopqrstuvwxyz0123456789";
    let tools = Tools::new(&["codex"]);
    let p = written_elsewhere(&tools);
    let config = p.home.path().join("agents/helper/.codex/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        format!(
            "{text}\n[mcp_servers.github]\ncommand = \"npx\"\ndefault_tools_approval_mode = \"prompt\"\ndisabled_tools = [\"x.{token}\"]\n"
        ),
    )
    .unwrap();
    let mut all = String::new();
    for args in [
        &["import", "helper"][..],
        &["import", "--json"],
        &["import", "--yes"],
    ] {
        let out = p.escadre_with(&tools).args(args).output().unwrap();
        all += &String::from_utf8(out.stdout).unwrap();
        all += &String::from_utf8(out.stderr).unwrap();
    }
    all += &std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default();
    assert!(
        all.contains(
            "mcp_servers.github lists a tool that looks like it holds a secret, so it isn't shown"
        ),
        "{all}"
    );
    assert!(
        all.contains("if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now"),
        "{all}"
    );
    for part in [
        token.to_string(),
        token.to_uppercase(),
        "abcdefghijklmnop".to_string(),
    ] {
        assert!(!all.contains(&part), "{all}");
    }
    tools.assert_only_version();
}
