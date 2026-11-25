//! What `import` lists for `claude-managed-agents` (M7 spec §7.3): the account's live agents
//! through `read`'s projection, tagged ones under their tag, and a fixture per row.

mod common;

use common::{applied, ctx};
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_claude_managed_agents::testing::FakeAccount;
use escadre_provider::http::Method;
use escadre_provider::{
    Diagnostic, ImportedAgent, ImportedRights, ListContext, Provider, ToolSpec, Unsupported,
};
use serde_json::{Value, json};

/// What DECISIONS 80 appends where it leaves file text out.
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

fn list(provider: &ClaudeManagedAgents, account: &FakeAccount) -> Vec<ImportedAgent> {
    provider
        .list(&ListContext {
            host: ctx(account, "ANTHROPIC_API_KEY"),
            paths: Vec::new(),
        })
        .unwrap()
}

/// The one agent `config` creates in a fresh account, as listed, and its id.
fn listed(config: Value) -> (ImportedAgent, String) {
    let account = FakeAccount::new();
    let id = account.create_agent(config);
    let mut agents = list(&ClaudeManagedAgents::default(), &account);
    assert_eq!(agents.len(), 1);
    (agents.remove(0), id)
}

/// An agent toolset whose tools are allowed by default, with `configs`.
fn toolset(configs: Value) -> Value {
    json!({
        "type": "agent_toolset_20260401",
        "default_config": { "enabled": true, "permission_policy": { "type": "always_allow" } },
        "configs": configs,
    })
}

#[test]
fn turns_an_agent_escadre_created_back_into_its_agent() {
    let account = FakeAccount::new();
    applied(&account);
    let before = account.requests().len();
    let agents = list(&ClaudeManagedAgents::default(), &account);
    let agent = &agents[0];
    assert_eq!(
        (
            agent.name.as_str(),
            agent.identity.as_str(),
            agent.name_is_native,
            agent.native.as_str()
        ),
        (
            "researcher",
            "researcher",
            true,
            "agent_test0001 (researcher)"
        )
    );
    assert_eq!(
        agent.role,
        "You research questions and cite your sources.\n"
    );
    assert_eq!(agent.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec!["web.search".into(), "docs.search".into()],
            ask: vec![],
            deny: vec!["shell".into(), "files.write".into()],
        }
    );
    assert_eq!(
        agent.tools,
        [ToolSpec::Http {
            name: "docs".into(),
            url: "https://mcp.example.com/mcp".into(),
            headers: Default::default(),
        }]
    );
    assert_eq!(agent.files, ["claude-managed-agents://agents/researcher"]);
    // Its skills are Escadre's own, so `escadre.yaml`'s agent adopts it (§7.5 rule 1): a warning
    // says what an import without them needs, and never blocks the adoption (DECISIONS 88 N1).
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning(
                "claude-managed-agents/tagged",
                "researcher carries Escadre's tag, so another Escadre state may manage it"
            )
            .with_fix(
                "import it only if no other Escadre state manages it; otherwise apply from that state, or share it"
            ),
            Diagnostic::warning(
                "claude-managed-agents/own-skills",
                "researcher uses skills Escadre uploaded, and import can't download them"
            )
            .with_fix(
                "restore escadre.yaml and its skills folder, then rerun escadre import to adopt it"
            ),
        ]
    );
    assert!(agent.vars.is_empty() && agent.secrets.is_empty());
    assert!(
        account.requests()[before..]
            .iter()
            .all(|r| r.method == Method::Get),
        "list sends only GETs"
    );
}

#[test]
fn says_why_an_agent_cant_be_imported_as_it_is() {
    let account = FakeAccount::new();
    let provider = ClaudeManagedAgents::default();
    account.create_agent(json!({
        "name": "Research bot",
        "model": { "id": "claude-opus-5-5", "effort": "high" },
        "system": "Research.",
        "multiagent": { "type": "coordinator" },
        "tools": [{
            "type": "agent_toolset_20260401",
            "default_config": { "enabled": true, "permission_policy": { "type": "always_allow" } },
            "configs": [
                { "name": "bash", "enabled": true, "permission_policy": { "type": "auto" } },
                { "name": "read", "enabled": true, "permission_policy": { "type": "always_ask" } }
            ]
        }],
        "metadata": {}
    }));
    let agent = list(&provider, &account).remove(0);
    let label = format!("{} (Research bot)", agent.native.split(' ').next().unwrap());
    assert_eq!(agent.name, "research-bot");
    assert_eq!(agent.identity, "");
    assert_eq!(agent.warnings, [], "an untagged agent is no other state's");
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new(&label, "isn't tagged for Escadre")
                .with_fix("add the metadata key escadre_agent with the value research-bot to it, then rerun escadre import"),
            Unsupported::new(&label, "has settings Escadre doesn't manage: multiagent, model effort")
                .with_fix("leave it out of Escadre for now if they restrict it; otherwise remove them in the account, then rerun escadre import"),
            Unsupported::new(&label, "has tool settings Escadre can't express: auto on bash, read, glob and grep set differently")
                .with_fix("leave it out of Escadre for now, or set them the same way in the account, then rerun escadre import"),
        ]
    );
}

#[test]
fn names_every_setting_escadre_doesnt_manage() {
    let (agent, id) = listed(json!({
        "name": "writer",
        "model": { "id": "claude-opus-5-5", "speed": "fast", "inference_geo": "us" },
        "tools": [
            toolset(json!([])),
            { "type": "custom", "name": "lookup", "input_schema": { "type": "object" } }
        ],
        "execution_identity": { "type": "aws_role", "role_arn": "arn:aws:iam::123456789012:role/w" },
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "has settings Escadre doesn't manage: custom tools, speed, inference_geo, execution identity"
        )
        .with_fix("leave it out of Escadre for now if they restrict it; otherwise remove them in the account, then rerun escadre import")]
    );
    // The API's default speed is no setting of its own.
    let (agent, _) = listed(json!({
        "name": "writer",
        "model": { "id": "claude-opus-5-5", "speed": "standard" },
        "tools": [toolset(json!([]))],
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(agent.unsupported, []);
    assert_eq!(agent.role, "", "no system prompt, no role text");
}

#[test]
fn says_it_cant_download_skills_escadre_didnt_upload() {
    let account = FakeAccount::new();
    let (skill, version) = account.upload_skill("cite-sources", &[("SKILL.md", "Cite.\n")]);
    let id = account.create_agent(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "tools": [toolset(json!([]))],
        "skills": [
            { "type": "anthropic", "skill_id": "xlsx" },
            { "type": "custom", "skill_id": skill, "version": version }
        ],
        "metadata": { "escadre_agent": "writer" }
    }));
    let agent = list(&ClaudeManagedAgents::default(), &account).remove(0);
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "has skills, and Escadre can't download them"
        )]
    );
    assert_eq!(agent.skills, []);
    // Another agent's upload is no skill of this one's.
    let account = FakeAccount::new();
    let (skill, version) = account.upload_skill(
        "escadre:researcher/cite-sources@sha256-7171133cb720613d",
        &[("SKILL.md", "Cite.\n")],
    );
    let id = account.create_agent(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "tools": [toolset(json!([]))],
        "skills": [{ "type": "custom", "skill_id": skill, "version": version }],
        "metadata": { "escadre_agent": "writer" }
    }));
    let agent = list(&ClaudeManagedAgents::default(), &account).remove(0);
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "has skills, and Escadre can't download them"
        )]
    );
    assert!(
        !agent
            .warnings
            .iter()
            .any(|w| w.code.ends_with("own-skills"))
    );
    // Its own upload beside one added by hand: restoring escadre.yaml wouldn't adopt it, so no
    // warning promises that.
    let account = FakeAccount::new();
    let (own, own_version) = account.upload_skill(
        "escadre:writer/cite-sources@sha256-7171133cb720613d",
        &[("SKILL.md", "Cite.\n")],
    );
    let (skill, version) = account.upload_skill("notes", &[("SKILL.md", "Notes.\n")]);
    let id = account.create_agent(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "tools": [toolset(json!([]))],
        "skills": [
            { "type": "custom", "skill_id": own, "version": own_version },
            { "type": "custom", "skill_id": skill, "version": version }
        ],
        "metadata": { "escadre_agent": "writer" }
    }));
    let agent = list(&ClaudeManagedAgents::default(), &account).remove(0);
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "has skills, and Escadre can't download them"
        )]
    );
    assert!(
        !agent
            .warnings
            .iter()
            .any(|w| w.code.ends_with("own-skills"))
    );
}

#[test]
fn names_toolsets_escadre_never_writes() {
    let fix = "leave it out of Escadre for now";
    // Every built-in asks, or is off, by default: Escadre's default allows (DECISIONS 88 N2).
    for (default, said) in [
        (
            json!({ "enabled": true, "permission_policy": { "type": "always_ask" } }),
            "always_ask",
        ),
        (json!({ "enabled": false }), "off"),
        (
            json!({ "enabled": true, "permission_policy": { "type": "auto" } }),
            "auto",
        ),
    ] {
        let (agent, id) = listed(json!({
            "name": "writer",
            "model": "claude-opus-5-5",
            "tools": [{ "type": "agent_toolset_20260401", "default_config": default, "configs": [] }],
            "metadata": { "escadre_agent": "writer" }
        }));
        assert_eq!(
            agent.unsupported,
            [Unsupported::new(
                format!("{id} (writer)"),
                format!("has tool settings Escadre can't express: {said} as the default")
            )
            .with_fix("leave it out of Escadre for now, or set them the same way in the account, then rerun escadre import")]
        );
    }
    // An MCP server off by default, which Escadre leaves out of the agent instead (N3).
    let (agent, id) = listed(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "mcp_servers": [{ "type": "url", "name": "jira", "url": "https://jira.example.com/mcp" }],
        "tools": [
            toolset(json!([])),
            {
                "type": "mcp_toolset",
                "mcp_server_name": "jira",
                "default_config": { "enabled": false },
                "configs": [
                    { "name": "search", "enabled": true, "permission_policy": { "type": "always_allow" } },
                    { "name": "search issues", "enabled": true }
                ]
            }
        ],
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "turns mcp server jira off, and Escadre leaves such a server out of the agent"
        )
        .with_fix("remove the server from the agent in the account, then rerun escadre import")]
    );
    // Its tools aren't read, even those turned back on: the server is off.
    assert!(
        !agent
            .rights
            .allow
            .iter()
            .chain(&agent.rights.ask)
            .chain(&agent.rights.deny)
            .any(|r| r.starts_with("jira.")),
        "{:?}",
        agent.rights
    );
    // No agent toolset at all (N4): adding one would widen it.
    let (agent, id) = listed(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "has no agent toolset, and Escadre always writes one"
        )
        .with_fix(fix)]
    );
}

#[test]
fn turns_toolsets_back_into_rights() {
    let (agent, _) = listed(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "system": "Write.",
        "mcp_servers": [
            { "type": "url", "name": "docs", "url": "HTTPS://MCP.Example.com:443/mcp/" },
            { "type": "url", "name": "jira", "url": "https://jira.example.com/mcp?project=OPS" }
        ],
        "tools": [
            toolset(json!([
                { "name": "bash", "enabled": true, "permission_policy": { "type": "always_ask" } },
                { "name": "read", "enabled": false },
                { "name": "glob", "enabled": false },
                { "name": "grep", "enabled": false },
                { "name": "write", "enabled": true, "permission_policy": { "type": "always_ask" } },
                { "name": "edit", "enabled": true, "permission_policy": { "type": "always_ask" } },
                { "name": "web_search", "enabled": false }
            ])),
            {
                "type": "mcp_toolset",
                "mcp_server_name": "jira",
                "default_config": { "enabled": true, "permission_policy": { "type": "always_allow" } },
                "configs": [{ "name": "delete_issue", "enabled": false }]
            },
            {
                "type": "mcp_toolset",
                "mcp_server_name": "docs",
                "configs": [
                    { "name": "search", "permission_policy": { "type": "always_allow" } },
                    { "name": "read_page", "enabled": true, "permission_policy": { "type": "always_ask" } }
                ]
            }
        ],
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(agent.unsupported, []);
    assert_eq!(agent.role, "Write.\n");
    // Built-ins in built-in order at the level that isn't their unlisted one, then each server
    // in name order: its `*`, then its named tools.
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec!["web.fetch".into(), "docs.search".into(), "jira.*".into()],
            ask: vec![],
            deny: vec!["files.read".into(), "jira.delete_issue".into()],
        }
    );
    assert_eq!(
        agent.tools,
        [
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://mcp.example.com/mcp".into(),
                headers: Default::default(),
            },
            ToolSpec::Http {
                name: "jira".into(),
                url: "https://jira.example.com/mcp?project=OPS".into(),
                headers: Default::default(),
            },
        ]
    );
    // Text in a url's query string goes into `escadre.yaml`: you check it isn't a secret.
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning(
                "claude-managed-agents/tagged",
                "writer carries Escadre's tag, so another Escadre state may manage it"
            )
            .with_fix(
                "import it only if no other Escadre state manages it; otherwise apply from that state, or share it"
            ),
            Diagnostic::warning(
                "import/literal-value",
                "tools.jira.url stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
        ]
    );
}

#[test]
fn names_each_tool_setting_it_cant_express() {
    let (agent, id) = listed(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "mcp_servers": [{ "type": "url", "name": "docs", "url": "https://mcp.example.com/mcp" }],
        "tools": [
            toolset(json!([
                { "name": "grep", "enabled": true, "permission_policy": { "type": "auto" } },
                { "name": "write", "enabled": false },
                { "name": "web_fetch", "enabled": true, "permission_policy": { "type": "ghp_testtoken0123456789abcdefABCD" } }
            ])),
            {
                "type": "mcp_toolset",
                "mcp_server_name": "docs",
                "default_config": { "enabled": true, "permission_policy": { "type": "auto" } },
                "configs": [{ "name": "search", "enabled": true, "permission_policy": { "type": "Auto Mode" } }]
            }
        ],
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            format!("{id} (writer)"),
            "has tool settings Escadre can't express: auto on grep, write and edit set differently, another policy on web_fetch, auto on docs, another policy on docs.search"
        )
        .with_fix("leave it out of Escadre for now, or set them the same way in the account, then rerun escadre import")]
    );
    let text = format!("{agent:?}");
    assert!(!text.contains("testtoken") && !text.contains("Auto Mode"));
    // A right whose tools aren't all expressible gets no level from the others.
    let (agent, _) = listed(json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "tools": [toolset(json!([
            { "name": "write", "enabled": true, "permission_policy": { "type": "auto" } },
            { "name": "edit", "enabled": false }
        ]))],
        "metadata": { "escadre_agent": "writer" }
    }));
    assert_eq!(
        agent.unsupported[0].message,
        "has tool settings Escadre can't express: auto on write"
    );
    assert!(!agent.rights.deny.contains(&"files.write".to_string()));
}

#[test]
fn never_shows_text_that_looks_like_a_secret() {
    let token = "ghp_testtoken0123456789abcdefABCD";
    let account = FakeAccount::new();
    let hidden = account.create_agent(json!({
        "name": token,
        "model": "claude-opus-5-5",
        "mcp_servers": [
            { "type": "url", "name": token, "url": "https://a.example.com/mcp" },
            { "type": "url", "name": "Docs Server", "url": "https://b.example.com/mcp" },
            { "type": "url", "name": "web", "url": "https://c.example.com/mcp" },
            { "type": "url", "name": "jira", "url": format!("https://jira.example.com/mcp?api_key={token}") },
            { "type": "url", "name": "wiki", "url": "https://bot:hunter2@wiki.example.com/mcp" },
            { "type": "url", "name": "docs", "url": "https://d.example.com/mcp" },
            { "type": "sse", "name": "events", "url": "https://e.example.com/mcp" }
        ],
        "tools": [
            toolset(json!([])),
            { "type": "mcp_toolset", "mcp_server_name": token },
            { "type": "mcp_toolset", "mcp_server_name": "Docs Server" },
            { "type": "mcp_toolset", "mcp_server_name": "web" },
            { "type": "mcp_toolset", "mcp_server_name": "jira" },
            { "type": "mcp_toolset", "mcp_server_name": "wiki" },
            {
                "type": "mcp_toolset",
                "mcp_server_name": "events",
                "default_config": { "enabled": true, "permission_policy": { "type": "always_allow" } }
            },
            {
                "type": "mcp_toolset",
                "mcp_server_name": "docs",
                "configs": [
                    { "name": token, "enabled": false },
                    { "name": "read page", "enabled": false },
                    { "name": "search", "enabled": false }
                ]
            }
        ],
        "metadata": { "escadre_agent": "reviewer", "other": token }
    }));
    let agent = list(&ClaudeManagedAgents::default(), &account).remove(0);
    // A tag in M1's grammar is a name, shown like every agent name (DECISIONS 70).
    assert_eq!(
        (agent.name.as_str(), agent.native.as_str()),
        ("reviewer", hidden.as_str())
    );
    let row = |message: &str, fix: &str| Unsupported::new(&hidden, message).with_fix(fix);
    let rename = "rename it in the account with lowercase letters, digits and dashes (not shell, files or web), then rerun escadre import";
    assert_eq!(
        agent.unsupported,
        [
            // Servers in the projection's order: by name.
            row(
                "has an mcp server name Escadre can't use: \"Docs Server\"",
                rename
            ),
            // A server of another kind isn't a tool Escadre writes.
            row(
                "has an mcp server of a type Escadre doesn't write",
                "leave it out of Escadre for now"
            ),
            row(
                &format!("has an mcp server name Escadre can't use {NOT_SHOWN}"),
                rename
            ),
            row(
                "has a credential in the url of mcp server jira",
                "move it to a vault credential in the account, then rerun escadre import"
            ),
            row("has an mcp server name Escadre can't use: \"web\"", rename),
            row(
                "has a credential in the url of mcp server wiki",
                "move it to a vault credential in the account, then rerun escadre import"
            ),
            row(
                "sets a tool of mcp server docs whose name looks like it holds a secret, so it isn't shown",
                "leave it out of Escadre for now"
            ),
            row(
                "sets the tool \"read page\" of mcp server docs, and a right can't name it",
                "leave it out of Escadre for now"
            ),
        ]
    );
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec![
                "shell".into(),
                "files.write".into(),
                "web.fetch".into(),
                "web.search".into()
            ],
            ask: vec![],
            deny: vec!["docs.search".into()],
        }
    );
    assert_eq!(
        agent.tools,
        [ToolSpec::Http {
            name: "docs".into(),
            url: "https://d.example.com/mcp".into(),
            headers: Default::default(),
        }]
    );
    let text = format!("{agent:?}");
    for part in ["testtoken", "hunter2", "abcdefABCD"] {
        assert!(!text.contains(part), "{part} in {text}");
    }

    // Untagged, its name comes from its id.
    let account = FakeAccount::new();
    let id = account.create_agent(json!({
        "name": token,
        "model": "claude-opus-5-5",
        "tools": [toolset(json!([]))],
        "metadata": { "escadre_agent": token }
    }));
    let agent = list(&ClaudeManagedAgents::default(), &account).remove(0);
    assert_eq!(
        (agent.name.as_str(), agent.native.as_str()),
        ("agent-test0001", id.as_str())
    );
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new(&id, "has an escadre_agent tag that isn't an agent name")
                .with_fix("set the metadata key escadre_agent to agent-test0001 on it, then rerun escadre import")
        ]
    );
    assert!(!format!("{agent:?}").contains("testtoken"));

    // A name whose agent name would look like a secret is left out too.
    let account = FakeAccount::new();
    let id = account.create_agent(json!({
        "name": "sk ant api03 abcdef0123456789",
        "model": "claude-opus-5-5",
        "metadata": {}
    }));
    let agent = list(&ClaudeManagedAgents::default(), &account).remove(0);
    assert_eq!(
        (agent.name.as_str(), agent.native.as_str()),
        ("agent-test0001", id.as_str())
    );
    assert!(!format!("{agent:?}").contains("abcdef0123"));
}

#[test]
fn never_takes_a_tag_that_looks_like_a_secret() {
    // DECISIONS 95 (c): a tag that is a name but looks like a secret is never the agent's name,
    // and never shows in a row or a warning, alone or shared.
    let tag = "sk-proj-testtoken0123456789";
    let account = FakeAccount::new();
    let config = |name: &str| {
        json!({
            "name": name,
            "model": "claude-opus-5-5",
            "tools": [toolset(json!([]))],
            "metadata": { "escadre_agent": tag }
        })
    };
    let first = account.create_agent(config("writer"));
    let second = account.create_agent(config("editor"));
    let agents = list(&ClaudeManagedAgents::default(), &account);
    let row = |id: &str, name: &str| {
        Unsupported::new(
            &format!("{id} ({name})"),
            "has an escadre_agent tag that looks like it holds a secret, so it isn't shown",
        )
        .with_fix(format!(
            "set the metadata key escadre_agent to {name} on it, then rerun escadre import"
        ))
    };
    for (agent, (id, name)) in agents.iter().zip([(&first, "writer"), (&second, "editor")]) {
        assert_eq!(agent.name, name);
        assert_eq!(agent.unsupported, [row(id, name)]);
        assert_eq!(agent.warnings, []);
    }
    assert!(!format!("{agents:?}").contains("testtoken"));
}

#[test]
fn blocks_agents_that_share_a_tag() {
    let account = FakeAccount::new();
    let config = json!({
        "name": "writer",
        "model": "claude-opus-5-5",
        "tools": [toolset(json!([]))],
        "metadata": { "escadre_agent": "writer" }
    });
    let first = account.create_agent(config.clone());
    let second = account.create_agent(config);
    let agents = list(&ClaudeManagedAgents::default(), &account);
    let shares = |id: &str, other: &str| {
        vec![
            Unsupported::new(
                format!("{id} (writer)"),
                format!("shares the tag escadre_agent=writer with {other}"),
            )
            .with_fix("keep the tag on one of them only, then rerun escadre import"),
        ]
    };
    assert_eq!(agents[0].unsupported, shares(&first, &second));
    assert_eq!(agents[1].unsupported, shares(&second, &first));
}

#[test]
fn lists_nothing_from_an_empty_account() {
    let account = FakeAccount::new();
    assert_eq!(list(&ClaudeManagedAgents::default(), &account), []);
    assert_eq!(
        account.calls(),
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100"
        ]
    );
}

/// DECISIONS 95 (d): a server name that is a valid tool name but looks like a secret goes through
/// the same check as one that isn't, and never reaches a tool or a row.
#[test]
fn hides_a_server_name_that_is_a_tool_name_but_looks_like_a_secret() {
    let name = "sk-abcdefghijklmnopqrstu";
    let (agent, id) = listed(json!({
        "name": "reviewer",
        "model": "claude-opus-5-5",
        "mcp_servers": [{ "type": "url", "name": name, "url": "https://a.example.com/mcp" }],
        "tools": [toolset(json!([])), { "type": "mcp_toolset", "mcp_server_name": name }],
        "metadata": { "escadre_agent": "reviewer" }
    }));
    let rows: Vec<&str> = agent
        .unsupported
        .iter()
        .map(|r| r.message.as_str())
        .collect();
    assert!(
        rows.contains(&"has an mcp server name Escadre can't use (it looks like it holds a secret, so it isn't shown)"),
        "{rows:?}"
    );
    assert!(agent.tools.is_empty());
    let shown = format!("{agent:?}").replace(&id, "");
    assert!(!shown.contains("abcdefghijklmnop"), "{shown}");
}
