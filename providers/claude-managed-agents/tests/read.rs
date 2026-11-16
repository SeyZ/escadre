//! Listing, projection, `inspect`, API errors and the conformance suite (M6 spec §5.1, §5.7 to
//! §5.9, §10).

mod common;

use common::{DOCUMENT, SKILL_MD, applied, ctx, mcp, researcher, resource, skill, url_tool};
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_claude_managed_agents::testing::FakeAccount;
use std::sync::atomic::{AtomicUsize, Ordering};

use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport, Method};
use escadre_provider::testing::{Case, conformance_api};
use escadre_provider::{
    Account, AgentSpec, BuiltinRight, Diagnostic, Error, Provider, ProviderContext, Right, Rights,
};
use serde_json::{Value, json};

const KEY: &str = "ANTHROPIC_API_KEY";

fn read(account: &FakeAccount, agent: &AgentSpec) -> Option<String> {
    ClaudeManagedAgents::default()
        .read(&resource(agent).id, &ctx(account, KEY))
        .unwrap()
}

/// An edit someone makes to an agent's members in the account.
type Edit = Box<dyn FnOnce(&mut serde_json::Map<String, Value>)>;

/// What a fresh command reads for `agent` after `edit` changed it in the account.
fn read_after(edit: impl FnOnce(&mut serde_json::Map<String, Value>)) -> Value {
    let account = FakeAccount::new();
    applied(&account);
    account.edit_agent("agent_test0001", edit);
    serde_json::from_str(&read(&account, &researcher()).unwrap()).unwrap()
}

#[test]
fn reads_both_response_shapes_as_one_document() {
    for account in [FakeAccount::new(), FakeAccount::new().resolved()] {
        let provider = applied(&account);
        let ctx = ctx(&account, KEY);
        assert_eq!(
            provider.read(&resource(&researcher()).id, &ctx),
            Ok(Some(DOCUMENT.into()))
        );
        assert_eq!(
            provider.inspect(&researcher(), &ctx),
            Ok(vec![]),
            "url_sources: null isn't a setting"
        );
        assert_eq!(
            read(&account, &researcher()).as_deref(),
            Some(DOCUMENT),
            "a fresh command reads the same"
        );
    }
}

#[test]
fn ignores_the_order_and_the_url_form_the_server_returns() {
    let account = FakeAccount::new().normalizing_urls();
    let (skill_id, version) = account.upload_skill(
        "escadre:researcher/cite-sources@sha256-7171133cb720613d",
        &[("cite-sources/SKILL.md", SKILL_MD)],
    );
    let shuffled = json!({
        "tools": [
            { "type": "mcp_toolset", "mcp_server_name": "docs", "configs": [{ "permission_policy": { "type": "always_allow" }, "name": "search" }] },
            { "default_config": { "permission_policy": { "type": "always_allow" } }, "type": "agent_toolset_20260401", "configs": [
                { "name": "write", "enabled": false },
                { "permission_policy": { "type": "always_ask" }, "name": "web_fetch" },
                { "name": "bash", "enabled": false, "permission_policy": { "type": "always_ask" } },
                { "name": "edit", "enabled": false },
                { "name": "read", "enabled": true }
            ] }
        ],
        "system": "You research questions and cite your sources.",
        "skills": [{ "version": version, "skill_id": skill_id, "type": "custom" }],
        "mcp_servers": [{ "url": "HTTPS://MCP.example.com:443/mcp/", "type": "url", "name": "docs" }],
        "metadata": { "team": "docs", "escadre_agent": "researcher" },
        "name": "Researcher (renamed)",
        "description": "Edited in the console",
        "model": { "id": "claude-opus-5-5", "effort": { "type": "high" } },
    });
    account.create_agent(shuffled);
    assert_eq!(read(&account, &researcher()).as_deref(), Some(DOCUMENT));
}

#[test]
fn reads_every_right_back_as_written() {
    let builtin = |right| Right::Builtin(right);
    let mut cases = vec![Rights::default()];
    for right in BuiltinRight::ALL {
        cases.push(Rights {
            allow: vec![builtin(right)],
            ..Rights::default()
        });
        cases.push(Rights {
            ask: vec![builtin(right)],
            ..Rights::default()
        });
        cases.push(Rights {
            deny: vec![builtin(right)],
            ..Rights::default()
        });
    }
    for (all, named) in [("allow", "deny"), ("ask", "allow"), ("none", "ask")] {
        let mut rights = Rights::default();
        match all {
            "allow" => rights.allow.push(mcp("docs", "*")),
            "ask" => rights.ask.push(mcp("docs", "*")),
            _ => {}
        }
        match named {
            "deny" => rights.deny.push(mcp("docs", "delete")),
            "allow" => rights.allow.push(mcp("docs", "search")),
            _ => rights.ask.push(mcp("docs", "search")),
        }
        cases.push(rights);
    }
    cases.push(Rights {
        deny: vec![mcp("docs", "*")],
        ..Rights::default()
    });
    for rights in cases {
        let agent = AgentSpec {
            rights: rights.clone(),
            skills: vec![],
            ..researcher()
        };
        for account in [FakeAccount::new(), FakeAccount::new().resolved()] {
            let provider = ClaudeManagedAgents::default();
            let ctx = ctx(&account, KEY);
            provider.write(&resource(&agent), &ctx).unwrap();
            assert_eq!(
                read(&account, &agent),
                Some(resource(&agent).content),
                "{rights:?}"
            );
        }
    }
}

#[test]
fn reads_what_escadre_never_writes_as_a_difference() {
    let differs = |edit: Edit, member: &str, read: Value| {
        let doc = read_after(edit);
        assert_eq!(doc[member], read, "{member}");
        assert_ne!(serde_json::to_string_pretty(&doc).unwrap(), DOCUMENT);
    };
    differs(
        Box::new(|c| {
            let tools = c["tools"].as_array_mut().unwrap();
            tools.push(json!({ "type": "custom", "name": "lookup", "input_schema": {} }));
        }),
        "tools",
        {
            let mut tools: Value =
                serde_json::from_str::<Value>(DOCUMENT).unwrap()["tools"].clone();
            tools
                .as_array_mut()
                .unwrap()
                .push(json!({ "name": "lookup", "type": "custom" }));
            tools
        },
    );
    differs(
        Box::new(|c| {
            c["skills"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "type": "anthropic", "skill_id": "xlsx", "version": "latest" }));
        }),
        "skills",
        json!([
            { "display_name": "escadre:researcher/cite-sources@sha256-7171133cb720613d", "type": "custom" },
            { "skill_id": "xlsx", "type": "anthropic", "version": "latest" }
        ]),
    );
    differs(
        Box::new(|c| {
            c.insert("execution_identity".into(), json!({ "type": "aws_role", "role_arn": "arn:aws:iam::1:role/x", "external_id": "e" }));
        }),
        "execution_identity",
        json!({ "type": "aws_role", "role_arn": "arn:aws:iam::1:role/x" }),
    );
    differs(
        Box::new(|c| {
            c.insert(
                "multiagent".into(),
                json!({ "type": "coordinator", "agents": [] }),
            );
        }),
        "multiagent",
        json!({ "type": "coordinator", "agents": [] }),
    );
    // A version someone else uploaded to the skill: the agent no longer runs the latest one.
    let account = FakeAccount::new();
    applied(&account);
    account.add_skill_version("skill_test0001");
    let doc: Value = serde_json::from_str(&read(&account, &researcher()).unwrap()).unwrap();
    assert_eq!(
        doc["skills"],
        json!([{ "skill_id": "skill_test0001", "type": "custom", "version": "skver_test0001" }])
    );
    // A pinned version the server doesn't echo can't be checked: it reads as a difference.
    let account = FakeAccount::new().without_pinned_versions();
    applied(&account);
    assert_ne!(read(&account, &researcher()).as_deref(), Some(DOCUMENT));
}

#[test]
fn keeps_reading_what_escadre_doesnt_manage_as_no_change() {
    let doc = read_after(|c| {
        c.insert("name".into(), json!("Renamed"));
        c.insert("description".into(), json!("Mine now"));
        c["metadata"]["team"] = json!("docs");
    });
    assert_eq!(serde_json::to_string_pretty(&doc).unwrap(), DOCUMENT);
}

#[test]
fn warns_about_tool_settings_escadre_doesnt_write() {
    let account = FakeAccount::new();
    applied(&account);
    account.edit_agent("agent_test0001", |c| {
        let configs = c["tools"][0]["configs"].as_array_mut().unwrap();
        let web_fetch = configs
            .iter_mut()
            .find(|t| t["name"] == "web_fetch")
            .unwrap();
        web_fetch["max_content_tokens"] = json!(2000);
        web_fetch["allowed_domains"] = json!(["docs.example.com"]);
        web_fetch["url_sources"] = Value::Null;
        web_fetch["blocked_domains"] = json!([]);
        web_fetch["user_location"] = json!({});
    });
    let provider = ClaudeManagedAgents::default();
    assert_eq!(
        provider.inspect(&researcher(), &ctx(&account, KEY)),
        Ok(vec![Diagnostic::warning(
            "claude-managed-agents/tool-options",
            "researcher's web_fetch has settings escadre.yaml doesn't describe: allowed_domains, max_content_tokens"
        )
        .with_fix("the next apply that changes researcher's tools drops them")
        .with_agent("researcher")
        .with_path(vec!["agents".into(), "researcher".into()])])
    );
    assert_eq!(
        read(&account, &researcher()).as_deref(),
        Some(DOCUMENT),
        "they aren't part of the document"
    );
}

#[test]
fn finds_its_agent_by_the_tag_only() {
    let account = FakeAccount::new();
    assert_eq!(read(&account, &researcher()), None);
    account.create_agent(json!({ "name": "researcher", "model": "claude-opus-5-5" }));
    assert_eq!(
        read(&account, &researcher()),
        None,
        "untagged is someone else's"
    );
    let tagged = account.create_agent(json!({ "name": "x", "model": "claude-opus-5-5", "metadata": { "escadre_agent": "researcher" } }));
    assert!(read(&account, &researcher()).is_some());
    account.archive_agent(&tagged);
    assert_eq!(
        read(&account, &researcher()),
        None,
        "archived reads as deleted"
    );
}

#[test]
fn pages_through_every_agent_and_skill() {
    let account = FakeAccount::new();
    for i in 0..250 {
        account.create_agent(json!({ "name": format!("a{i}"), "model": "claude-opus-5-5" }));
    }
    for i in 0..150 {
        account.upload_skill(&format!("s{i}"), &[("s/SKILL.md", "x")]);
    }
    assert_eq!(read(&account, &researcher()), None);
    assert_eq!(
        account.calls(),
        [
            "GET /v1/agents?limit=100",
            "GET /v1/agents?limit=100&page=100%7Climit%3D100",
            "GET /v1/agents?limit=100&page=200%7Climit%3D100",
            "GET /v1/skills?source=custom&limit=100",
            "GET /v1/skills?source=custom&limit=100&page=100%7Csource%3Dcustom%26limit%3D100",
        ]
    );
}

#[test]
fn stops_at_a_page_it_already_read() {
    let account = FakeAccount::new().stuck_paging();
    account.create_agent(json!({ "name": "a", "model": "claude-opus-5-5" }));
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let twice = Err(Error::from(Diagnostic::error(
        "claude-managed-agents/api",
        "the Claude API returned the same page twice",
    )));
    assert_eq!(
        provider.read(&resource(&researcher()).id, &ctx),
        twice.clone()
    );
    assert_eq!(
        provider.inspect(&researcher(), &ctx),
        twice.map(|_: Option<String>| vec![]),
        "a failed listing fails again, without a request"
    );
    assert_eq!(account.calls().len(), 2);
}

/// Answers every listing with an empty page and a cursor it never gave before, for 5000 pages.
#[derive(Default)]
struct Endless(AtomicUsize);

impl HttpTransport for Endless {
    fn send(&self, _request: &HttpRequest) -> escadre_provider::Result<HttpResponse> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        let next = (n < 5000).then(|| n.to_string());
        Ok(HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::to_vec(&json!({ "data": [], "next_page": next })).unwrap(),
        })
    }
}

#[test]
fn stops_paging_that_never_ends() {
    let endless = Endless::default();
    let empty = FakeAccount::new();
    let ctx = ProviderContext {
        http: Some(&endless),
        ..ctx(&empty, KEY)
    };
    assert_eq!(
        ClaudeManagedAgents::default().read(&resource(&researcher()).id, &ctx),
        Err(Error::from(Diagnostic::error(
            "claude-managed-agents/api",
            "the Claude API returned more than 1000 pages",
        )))
    );
    assert_eq!(endless.0.load(Ordering::SeqCst), 1000);
}

/// Answers every request with `status` and `body`.
struct Answer(u16, &'static str);

impl HttpTransport for Answer {
    fn send(&self, _request: &HttpRequest) -> escadre_provider::Result<HttpResponse> {
        Ok(HttpResponse {
            status: self.0,
            headers: vec![],
            body: self.1.as_bytes().to_vec(),
        })
    }
}

#[test]
fn turns_api_errors_into_diagnostics() {
    let fail = |status: u16, message: &str| {
        let account = FakeAccount::new();
        account.fail(Method::Get, "/v1/agents", status, message);
        ClaudeManagedAgents::default()
            .read(
                &resource(&researcher()).id,
                &ctx(&account, "PROD_ANTHROPIC_API_KEY"),
            )
            .unwrap_err()
    };
    assert_eq!(
        fail(401, "invalid x-api-key"),
        Error::from(
            Diagnostic::error(
                "claude-managed-agents/unauthorized",
                "the Claude API rejected the key in PROD_ANTHROPIC_API_KEY"
            )
            .with_fix("check its value in your environment or .env")
        )
    );
    assert_eq!(
        fail(403, "This key can't reach the workspace of this agent"),
        Error::from(
            Diagnostic::error(
                "claude-managed-agents/api",
                "the Claude API answered 403 permission_error: This key can't reach the workspace of this agent (request req_test403)"
            )
            .with_fix("use an API key created for that workspace")
        )
    );
    assert_eq!(
        fail(500, "internal error"),
        Error::from(Diagnostic::error(
            "claude-managed-agents/api",
            "the Claude API answered 500 api_error: internal error (request req_test500)"
        ))
    );
    assert_eq!(
        fail(409, "conflict"),
        Error::from(Diagnostic::error(
            "claude-managed-agents/api",
            "the Claude API answered 409 invalid_request_error: conflict (request req_test409)"
        )),
        "a 409 is a conflict only on an update"
    );
    let unreadable = |status| {
        Error::from(Diagnostic::error(
            "claude-managed-agents/api",
            format!("the Claude API sent a response Escadre can't read (status {status})"),
        ))
    };
    let empty = FakeAccount::new();
    for (answer, status) in [
        (Answer(200, "<html>"), 200),
        (Answer(200, "[]"), 200),
        (Answer(200, "{\"data\":7}"), 200),
        (Answer(200, "{\"data\":[7]}"), 200),
        (Answer(200, "{\"data\":[{\"id\":7}]}"), 200),
        (Answer(200, "{\"data\":[{\"name\":\"x\"}]}"), 200),
        (Answer(200, "{\"data\":[{\"id\":\"\"}]}"), 200),
        (Answer(200, "{\"data\":[],\"next_page\":7}"), 200),
        (Answer(502, "Bad Gateway"), 502),
        (Answer(500, "{\"error\":{\"type\":\"api_error\"}}"), 500),
    ] {
        let ctx = ProviderContext {
            http: Some(&answer),
            ..ctx(&empty, KEY)
        };
        assert_eq!(
            ClaudeManagedAgents::default().read(&resource(&researcher()).id, &ctx),
            Err(unreadable(status))
        );
    }
}

#[test]
fn refuses_two_variables_that_reach_one_workspace() {
    let account = FakeAccount::new();
    applied(&account);
    let provider = ClaudeManagedAgents::default();
    let id = resource(&researcher()).id;
    assert!(provider.read(&id, &ctx(&account, KEY)).unwrap().is_some());
    let same = Err(Error::from(
        Diagnostic::error(
            "claude-managed-agents/same-workspace",
            "ANTHROPIC_API_KEY and PROD_ANTHROPIC_API_KEY reach the same workspace (agent_test0001 is in both)"
        )
        .with_fix("use one variable for that workspace in escadre.yaml")
    ));
    let prod = ctx(&account, "PROD_ANTHROPIC_API_KEY");
    assert_eq!(provider.read(&id, &prod), same);
    let before = account.calls().len();
    assert_eq!(provider.remove(&id, &prod), same.clone().map(|_| ()));
    assert_eq!(
        provider.write(&resource(&researcher()), &prod),
        same.map(|_| ())
    );
    assert_eq!(account.calls().len(), before, "nothing sent");
    let other = FakeAccount::named("prod");
    let prod = ProviderContext {
        account: Some(Account {
            target: Some("prod".into()),
            key_var: "PROD_ANTHROPIC_API_KEY".into(),
            base_url: "https://gw.example".into(),
        }),
        ..ctx(&other, "PROD_ANTHROPIC_API_KEY")
    };
    assert_eq!(provider.read(&id, &prod), Ok(None), "another workspace");
}

#[test]
fn sends_you_to_the_state_that_manages_the_agent() {
    // Only a live agent with the tag reads as one Escadre doesn't manage, and archiving it
    // would break the checkout that does (DECISIONS 72); `import` adopts it when no other state
    // does (M7 spec §12, DECISIONS 73 R26).
    assert_eq!(
        ClaudeManagedAgents::default().unmanaged_fix(&researcher(), &resource(&researcher())),
        Ok(Some(
            "if no other Escadre state manages it, run escadre import researcher --provider claude-managed-agents to adopt it (add --on <target> if it runs on one); otherwise apply from that state, or share it".into()
        ))
    );
}

#[test]
fn passes_the_conformance_suite_in_both_shapes() {
    let bare = AgentSpec {
        name: "bare".into(),
        rights: Rights::default(),
        skills: vec![],
        tools: vec![],
        ..researcher()
    };
    let busy = AgentSpec {
        name: "busy".into(),
        skills: vec![
            skill("one", SKILL_MD),
            skill("two", &SKILL_MD.replace("every", "each")),
        ],
        tools: vec![
            url_tool("docs", "https://mcp.example.com/mcp", &[]),
            url_tool("issues", "https://Issues.example:443/", &[]),
        ],
        rights: Rights {
            allow: vec![mcp("docs", "*")],
            ask: vec![Right::Builtin(BuiltinRight::Shell)],
            deny: vec![mcp("issues", "close")],
        },
        ..researcher()
    };
    // A folder name holding what a label's hash follows: the label still splits at its hash.
    let odd = AgentSpec {
        name: "odd".into(),
        skills: vec![skill("cite@sha256-0", SKILL_MD)],
        ..researcher()
    };
    let cases = [
        Case::new("the spec example", researcher()),
        Case::new("a bare agent", bare),
        Case::new("two skills and two servers", busy),
        Case::new("a skill named like a label", odd),
    ];
    let provider = ClaudeManagedAgents::default();
    conformance_api(&provider, &cases, &|| Box::new(FakeAccount::new()));
    conformance_api(&ClaudeManagedAgents::default(), &cases, &|| {
        Box::new(FakeAccount::new().resolved())
    });
    conformance_api(&ClaudeManagedAgents::default(), &cases, &|| {
        Box::new(FakeAccount::new().normalizing_urls())
    });
}
