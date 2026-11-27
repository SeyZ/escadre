//! `import` end to end for `claude-managed-agents` (M7 spec §7.1, §7.3): listing an account is a
//! request you ask for, an agent Escadre created imports with no change, and the API key never
//! shows.

mod common;

use common::{Project, Tools, project_with};
use escadre_claude_managed_agents::testing::{FakeAccount, FakeServer, serve};
use escadre_provider::http::Method;

const KEY: &str = "sk-ant-canary-5e1b7c";

fn run(p: &Project, server: &FakeServer, args: &[&str]) -> (Option<i32>, String, String) {
    let out = p
        .escadre_with(&Tools::new(&[]))
        .env("ANTHROPIC_API_KEY", KEY)
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// The warning every agent carrying Escadre's tag gets (DECISIONS 73 R26).
fn tagged(agent: &str) -> String {
    format!(
        "  ! {agent} carries Escadre's tag, so another Escadre state may manage it\n    → import it only if no other Escadre state manages it; otherwise apply from that state, or share it\n"
    )
}

/// The warning an agent using its own Escadre skills gets (DECISIONS 88 N1).
fn own_skills(agent: &str) -> String {
    format!(
        "  ! {agent} uses skills Escadre uploaded, and import can't download them\n    → restore escadre.yaml and its skills folder, then rerun escadre import to adopt it\n"
    )
}

/// Every request since `before` was a `GET`.
fn only_gets(server: &FakeServer, before: usize) -> bool {
    server.account().requests()[before..]
        .iter()
        .all(|r| r.method == Method::Get)
}

#[test]
fn imports_an_agent_from_the_account_only_when_you_ask() {
    let p = project_with(
        "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./reviewer.md\n    rights:\n      deny: [shell]\n",
    );
    let server = serve(FakeAccount::new());
    assert_eq!(run(&p, &server, &["apply", "--yes"]).0, Some(0));
    std::fs::remove_file(p.path("escadre.yaml")).unwrap();
    std::fs::remove_dir_all(p.path(".escadre")).unwrap();
    let before = server.account().requests().len();
    assert_eq!(
        run(&p, &server, &["import"]),
        (
            Some(0),
            "\n  No agents to import on this machine.\n".into(),
            String::new()
        ),
        "an account is listed only when you name it"
    );
    assert_eq!(server.account().requests().len(), before, "nothing sent");
    // Without its key, the account isn't reached.
    let out = p
        .escadre_with(&Tools::new(&[]))
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .args(["import", "--provider", "claude-managed-agents"])
        .output()
        .unwrap();
    assert_eq!(
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap()
        ),
        (
            Some(1),
            String::new(),
            "  ✕ ANTHROPIC_API_KEY isn't set\n    → export it, or add it to .env next to escadre.yaml\n".into()
        )
    );
    assert_eq!(server.account().requests().len(), before, "nothing sent");
    let preview = run(
        &p,
        &server,
        &["import", "--provider", "claude-managed-agents"],
    );
    assert_eq!(
        preview,
        (
            Some(0),
            "\n  + researcher  claude-managed-agents  agent_test0001 (researcher)\n      + deny   shell\n      + roles/researcher.md\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n".into(),
            tagged("researcher")
        )
    );
    let json = run(
        &p,
        &server,
        &["import", "--provider", "claude-managed-agents", "--json"],
    );
    assert_eq!(json.0, Some(0));
    assert!(
        json.1
            .contains("\"native\": \"agent_test0001 (researcher)\""),
        "{}",
        json.1
    );
    assert!(!p.path("escadre.yaml").exists(), "a preview writes nothing");
    let (code, stdout, stderr) = run(
        &p,
        &server,
        &["import", "--provider", "claude-managed-agents", "--yes"],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.starts_with("\n  + researcher  claude-managed-agents  agent_test0001 (researcher)\n      + deny   shell\n      + roles/researcher.md\n"), "{stdout}");
    assert_eq!(
        p.read("escadre.yaml"),
        "version: 1\n\nagents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./roles/researcher.md\n    rights:\n      deny: [shell]\n"
    );
    assert_eq!(p.read("roles/researcher.md"), "Review pull requests.\n");
    assert_eq!(
        run(&p, &server, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert_eq!(
        run(&p, &server, &["drift"]),
        (
            Some(0),
            "\n  No drift. Everything matches the last apply.\n".into(),
            "  ! researcher: Escadre's claude-managed-agents support for rights, which a session can override, is experimental  escadre.yaml:8:5\n    → start sessions with the agent's id and no agent_with_overrides, so they use its latest version\n".into()
        )
    );
    assert!(only_gets(&server, before), "import sends only GETs");
    for text in [
        preview.1,
        preview.2,
        json.1,
        json.2,
        stdout,
        stderr,
        p.read(".escadre/state.json"),
    ] {
        assert!(!text.contains(KEY));
    }
}

#[test]
fn adopts_an_agent_escadre_yaml_has_when_its_state_is_lost() {
    // M6 spec §9's researcher, with its skill and its tool's header in a vault.
    let config = "version: 1\ntools:\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n\nagents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./roles/researcher.md\n    skills: [./skills/cite-sources]\n    tools: [docs]\n    rights:\n      allow: [files.read, web.search, docs.search]\n      ask: [web.fetch]\n      deny: [shell, files.write]\n";
    let p = project_with(config);
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(
        p.path("roles/researcher.md"),
        "You research questions and cite your sources.\n",
    )
    .unwrap();
    std::fs::create_dir_all(p.path("skills/cite-sources")).unwrap();
    std::fs::write(
        p.path("skills/cite-sources/SKILL.md"),
        "---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n\nLink every claim to the page it comes from.\n",
    )
    .unwrap();
    let server = serve(FakeAccount::new());
    assert_eq!(run(&p, &server, &["apply", "--yes"]).0, Some(0));
    std::fs::remove_dir_all(p.path(".escadre")).unwrap();
    let before = server.account().requests().len();
    // `plan` says how to bring it back, and the command it gives does.
    let (code, _, stderr) = run(&p, &server, &["plan"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("  ✕ researcher: agents/researcher already exists and isn't managed by Escadre\n    → if no other Escadre state manages it, run escadre import researcher --provider claude-managed-agents to adopt it (add --on <target> if it runs on one); otherwise apply from that state, or share it\n"),
        "{stderr}"
    );
    let (code, stdout, stderr) = run(
        &p,
        &server,
        &[
            "import",
            "researcher",
            "--provider",
            "claude-managed-agents",
            "--yes",
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.starts_with("\n  ~ researcher  claude-managed-agents  agent_test0001 (researcher)  (in escadre.yaml, not in state yet)\n"),
        "{stdout}"
    );
    // DECISIONS 88 amendment: escadre.yaml already names its skills, so no own-skills warning.
    assert!(stderr.ends_with(&tagged("researcher")), "{stderr}");
    assert!(!stderr.contains("uses skills Escadre uploaded"), "{stderr}");
    assert_eq!(p.read("escadre.yaml"), config, "adopting writes state only");
    let (code, stdout, _) = run(&p, &server, &["plan"]);
    assert_eq!(
        (code, stdout.as_str()),
        (Some(0), "\n  No changes. Your agents match escadre.yaml.\n")
    );
    for text in [stdout, stderr, p.read(".escadre/state.json")] {
        assert!(!text.contains(KEY));
    }
    // With the repository lost too, the warning says what an import of it needs.
    for lost in ["escadre.yaml", ".escadre", "roles", "skills"] {
        let path = p.path(lost);
        match path.is_dir() {
            true => std::fs::remove_dir_all(path).unwrap(),
            false => std::fs::remove_file(path).unwrap(),
        }
    }
    assert_eq!(
        run(&p, &server, &["import", "--provider", "claude-managed-agents"]),
        (
            Some(0),
            "\n  ✕ researcher  claude-managed-agents  agent_test0001 (researcher)\n      agents/researcher differs from what Escadre would write\n\n  1 can't be imported\n".into(),
            format!("{}{}", tagged("researcher"), own_skills("researcher"))
        )
    );
    assert!(only_gets(&server, before), "import sends only GETs");
}

#[test]
fn blocks_an_agent_it_cant_import_and_writes_nothing() {
    let p = project_with("agents: {}\n");
    let account = FakeAccount::new();
    let id = account.create_agent(serde_json::json!({
        "name": "Research bot",
        "model": "claude-opus-5-5",
        "system": "Research.",
        "metadata": {}
    }));
    let server = serve(account);
    let (code, stdout, stderr) = run(
        &p,
        &server,
        &["import", "--provider", "claude-managed-agents", "--yes"],
    );
    assert_eq!(
        (code, stdout, stderr),
        (
            Some(0),
            format!(
                "\n  ✕ research-bot  claude-managed-agents  {id} (Research bot)\n      {id} (Research bot) isn't tagged for Escadre\n        → add the metadata key escadre_agent with the value research-bot to it, then rerun escadre import\n      and 1 more: run escadre import research-bot to see them\n\n  1 can't be imported\n"
            ),
            String::new()
        )
    );
    assert_eq!(p.read("escadre.yaml"), "agents: {}\n");
    assert!(!p.path(".escadre").exists());
}

#[test]
fn lists_the_account_of_the_target_you_name() {
    const PROD_KEY: &str = "sk-ant-prod-0a1b2c";
    let targets = "targets:\n  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\n  ci:\n    hosts: [ci-1.internal]\n\n";
    let p = project_with(&format!(
        "{targets}agents:\n  writer:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n"
    ));
    let server = serve(FakeAccount::new());
    let with_prod = |args: &[&str]| {
        let out = p
            .escadre_with(&Tools::new(&[]))
            .env("PROD_ANTHROPIC_API_KEY", PROD_KEY)
            .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    assert_eq!(with_prod(&["apply", "--yes"]).0, Some(0));
    std::fs::write(p.path("escadre.yaml"), format!("{targets}agents: {{}}\n")).unwrap();
    std::fs::remove_dir_all(p.path(".escadre")).unwrap();
    let before = server.account().requests().len();
    // A provider that can't run on the target is refused before anything is reached.
    assert_eq!(
        with_prod(&["import", "--on", "ci", "--provider", "claude-managed-agents"]),
        (
            Some(1),
            String::new(),
            "  ✕ claude-managed-agents runs in a provider account, but target ci lists hosts\n    → point --on at a target with an api_key, or leave --on out to use ANTHROPIC_API_KEY\n".into()
        )
    );
    assert_eq!(
        with_prod(&["import", "--on", "prod", "--provider", "claude-code"]),
        (
            Some(1),
            String::new(),
            "  ✕ claude-code runs on a machine, but target prod is a provider account\n    → point --on at a target with hosts, or leave --on out\n".into()
        )
    );
    // A provider name that resolves to none is that error, whatever the target.
    assert_eq!(
        with_prod(&["import", "--on", "prod", "--provider", "bogus"]),
        (
            Some(1),
            String::new(),
            "  ✕ unknown provider \"bogus\"\n    → available providers: claude-code, codex, openclaw, hermes, claude-managed-agents, gemini-cli, cursor, opencode, pi, kimi, grok-build\n".into()
        )
    );
    assert_eq!(server.account().requests().len(), before, "nothing sent");
    // An API target lists its account, with its own key, for every API provider.
    let preview = with_prod(&["import", "--on", "prod"]);
    assert_eq!(
        preview,
        (
            Some(0),
            "\n  + writer  claude-managed-agents  agent_test0001 (writer)  on prod\n      + roles/writer.md\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n".into(),
            tagged("writer")
        )
    );
    let (code, stdout, stderr) = with_prod(&["import", "--on", "prod", "--yes"]);
    assert_eq!(
        (code, stdout.as_str()),
        (
            Some(0),
            "\n  + writer  claude-managed-agents  agent_test0001 (writer)  on prod\n      + roles/writer.md\n\n  1 to import\n\n  ✓ writer  claude-managed-agents  imported\n\n  Done. 1 imported.\n"
        )
    );
    assert_eq!(
        p.read("escadre.yaml"),
        format!(
            "{targets}agents:\n  writer:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./roles/writer.md\n"
        )
    );
    assert_eq!(
        with_prod(&["plan"]),
        (
            Some(0),
            "\n  No changes. Your agents match escadre.yaml.\n".into(),
            String::new()
        )
    );
    let state = p.read(".escadre/state.json");
    assert!(
        state.contains("\"account\": \"PROD_ANTHROPIC_API_KEY\""),
        "{state}"
    );
    assert!(only_gets(&server, before), "import sends only GETs");
    for text in [preview.1, preview.2, stdout, stderr, state] {
        assert!(!text.contains(PROD_KEY));
    }
}
