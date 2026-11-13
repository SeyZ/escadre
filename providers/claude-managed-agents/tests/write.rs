//! `write`, `remove`, notes and warnings against the fake account (M6 spec §5.7, §9).

mod common;

use std::sync::Mutex;

use common::{DOCUMENT, SKILL_MD, applied, ctx, researcher, resource, skill};
use escadre_claude_managed_agents::testing::FakeAccount;
use escadre_claude_managed_agents::{ClaudeManagedAgents, id_of};
use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport, Method, is_forwardable};
use escadre_provider::kit::json_keys::canonical;
use escadre_provider::{
    AgentSpec, ChangeAction, Diagnostic, Error, Provider, ProviderContext, Resource, SkillFile,
    SkillSpec, Upload,
};
use serde_json::{Value, json};

const KEY: &str = "ANTHROPIC_API_KEY";

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sorted(&map[k])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// §9's agent with another `SKILL.md`.
fn changed_skill() -> AgentSpec {
    AgentSpec {
        skills: vec![skill(
            "cite-sources",
            &SKILL_MD.replace("every claim", "each claim"),
        )],
        ..researcher()
    }
}

#[test]
fn creates_the_spec_example_with_four_requests() {
    let account = FakeAccount::new();
    let provider = applied(&account);
    assert_eq!(
        account.calls(),
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/skills",
            "POST /v1/agents"
        ]
    );
    let requests = account.requests();
    let version = ("anthropic-version".to_string(), "2026-10-21".to_string());
    let accept = ("accept".to_string(), "application/json".to_string());
    let beta = (
        "anthropic-beta".to_string(),
        "managed-agents-2026-04-01".to_string(),
    );
    assert_eq!(
        requests[0].headers,
        [version.clone(), accept.clone(), beta.clone()]
    );
    assert_eq!(
        requests[1].headers,
        [version.clone(), accept.clone()],
        "the Skills API takes no beta header"
    );
    assert_eq!(
        header(&requests[2], "content-type"),
        Some("multipart/form-data; boundary=escadre-7171133cb720613d")
    );
    assert_eq!(
        String::from_utf8(requests[2].body.clone()).unwrap(),
        "--escadre-7171133cb720613d\r\nContent-Disposition: form-data; name=\"display_name\"\r\n\r\nescadre:researcher/cite-sources@sha256-7171133cb720613d\r\n--escadre-7171133cb720613d\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite-sources/SKILL.md\"\r\nContent-Type: application/octet-stream\r\n\r\n---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n\nLink every claim to the page it comes from.\n\r\n--escadre-7171133cb720613d--\r\n"
    );
    assert_eq!(
        requests[3].headers,
        [
            version,
            accept,
            beta,
            ("content-type".to_string(), "application/json".to_string())
        ]
    );
    let mut expected: Value = serde_json::from_str(DOCUMENT).unwrap();
    expected["skills"] =
        json!([{ "skill_id": "skill_test0001", "type": "custom", "version": "skver_test0001" }]);
    expected["metadata"] = json!({ "escadre_agent": "researcher" });
    expected["name"] = json!("researcher");
    assert_eq!(
        requests[3].body,
        serde_json::to_vec(&sorted(&expected)).unwrap(),
        "keys sorted"
    );
    let ctx = ctx(&account, KEY);
    assert_eq!(
        provider.apply_note("researcher", ChangeAction::Create, &ctx),
        Ok(Some("agent_test0001 (version 1)".into()))
    );
    assert_eq!(
        provider.apply_note("researcher", ChangeAction::Destroy, &ctx),
        Ok(None)
    );
    assert_eq!(
        provider.read(&resource(&researcher()).id, &ctx),
        Ok(Some(DOCUMENT.into()))
    );
    provider.write(&resource(&researcher()), &ctx).unwrap();
    assert_eq!(
        account.calls().len(),
        4,
        "nothing more: the listing is up to date and nothing differs"
    );
    assert_eq!(provider.take_warnings(), vec![]);
}

#[test]
fn updates_only_what_differs_with_the_listed_version() {
    let account = FakeAccount::new();
    applied(&account);
    // Someone turns bash back on in the account.
    account.edit_agent("agent_test0001", |config| {
        let configs = config["tools"][0]["configs"].as_array_mut().unwrap();
        configs.retain(|c| c["name"] != "bash");
    });
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    assert_ne!(
        provider
            .read(&resource(&researcher()).id, &ctx)
            .unwrap()
            .as_deref(),
        Some(DOCUMENT)
    );
    provider.write(&resource(&researcher()), &ctx).unwrap();
    let calls = account.calls();
    assert_eq!(
        calls[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/agents/agent_test0001"
        ]
    );
    let document: Value = serde_json::from_str(DOCUMENT).unwrap();
    let expected =
        json!({ "mcp_servers": document["mcp_servers"], "tools": document["tools"], "version": 2 });
    let sent = &account.requests()[before + 2];
    assert_eq!(sent.body, serde_json::to_vec(&sorted(&expected)).unwrap());
    assert_eq!(
        provider.apply_note("researcher", ChangeAction::Update, &ctx),
        Ok(Some("agent_test0001 (version 3)".into()))
    );
    assert_eq!(
        provider.read(&resource(&researcher()).id, &ctx),
        Ok(Some(DOCUMENT.into()))
    );
}

#[test]
fn replaces_a_changed_skill_and_deletes_the_old_one() {
    let account = FakeAccount::new();
    applied(&account);
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    provider.write(&resource(&changed_skill()), &ctx).unwrap();
    assert_eq!(
        account.calls()[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/skills",
            "POST /v1/agents/agent_test0001",
            "DELETE /v1/skills/skill_test0001"
        ]
    );
    let update: Value = serde_json::from_slice(&account.requests()[before + 3].body).unwrap();
    assert_eq!(
        update,
        json!({ "skills": [{ "skill_id": "skill_test0002", "type": "custom", "version": "skver_test0002" }], "version": 1 })
    );
    assert_eq!(account.skills().len(), 1);
    assert_eq!(
        provider.read(&resource(&changed_skill()).id, &ctx),
        Ok(Some(resource(&changed_skill()).content))
    );
}

#[test]
fn uploads_again_after_an_interrupted_apply_and_deletes_the_leftover() {
    let account = FakeAccount::new();
    applied(&account);
    // An apply that uploaded the changed skill, then stopped before updating the agent.
    let label = serde_json::from_str::<Value>(&resource(&changed_skill()).content).unwrap()
        ["skills"][0]["display_name"]
        .as_str()
        .unwrap()
        .to_string();
    account.upload_skill(&label, &[("cite-sources/SKILL.md", "left over")]);
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    provider.write(&resource(&changed_skill()), &ctx).unwrap();
    assert_eq!(
        account.calls()[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/skills",
            "POST /v1/agents/agent_test0001",
            "DELETE /v1/skills/skill_test0001",
            "DELETE /v1/skills/skill_test0002"
        ]
    );
    let skills = account.skills();
    assert_eq!(
        (skills.len(), skills[0]["id"].clone()),
        (1, json!("skill_test0003"))
    );
    assert_eq!(
        account.skill_files("skill_test0003")[0].1,
        resource(&changed_skill()).uploads[0].content
    );
}

#[test]
fn reports_a_conflict_when_the_agent_changed_meanwhile() {
    let account = FakeAccount::new();
    applied(&account);
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let mut edited = researcher();
    edited.role = "Research faster.\n".into();
    provider.read(&resource(&edited).id, &ctx).unwrap();
    account.edit_agent("agent_test0001", |config| {
        config.insert("description".into(), json!("edited in the console"));
    });
    assert_eq!(
        provider.write(&resource(&edited), &ctx),
        Err(Error::from(
            Diagnostic::error(
                "claude-managed-agents/conflict",
                "researcher changed in the account while Escadre was applying"
            )
            .with_fix("run escadre plan again")
        ))
    );
    assert_eq!(
        account.agents()[0]["system"],
        "You research questions and cite your sources.",
        "nothing overwritten"
    );
}

#[test]
fn warns_when_an_old_skill_cant_be_deleted() {
    let account = FakeAccount::new();
    applied(&account);
    account.fail(Method::Delete, "/v1/skills/", 500, "internal error");
    let provider = ClaudeManagedAgents::default();
    provider
        .write(&resource(&changed_skill()), &ctx(&account, KEY))
        .unwrap();
    assert_eq!(
        provider.take_warnings(),
        [Diagnostic::warning(
            "claude-managed-agents/cleanup",
            "couldn't delete the old skill escadre:researcher/cite-sources@sha256-7171133cb720613d (skill_test0001): the Claude API answered 500 api_error: internal error (request req_test500)"
        )
        .with_fix("delete it in the account; the next apply tries again")
        .with_agent("researcher")
        .with_path(vec!["agents".into(), "researcher".into(), "skills".into()])]
    );
    assert_eq!(provider.take_warnings(), vec![], "taken once");
    assert_eq!(account.skills().len(), 2, "the old one is still there");
}

#[test]
fn tells_you_to_delete_a_removed_agents_skill_yourself() {
    let account = FakeAccount::new();
    applied(&account);
    account.fail(Method::Delete, "/v1/skills/", 500, "internal error");
    let provider = ClaudeManagedAgents::default();
    provider
        .remove(&resource(&researcher()).id, &ctx(&account, KEY))
        .unwrap();
    // No later apply removes researcher again, so none tries again.
    assert_eq!(
        provider.take_warnings(),
        [Diagnostic::warning(
            "claude-managed-agents/cleanup",
            "couldn't delete the old skill escadre:researcher/cite-sources@sha256-7171133cb720613d (skill_test0001): the Claude API answered 500 api_error: internal error (request req_test500)"
        )
        .with_fix("delete skill_test0001 in the account yourself; Escadre no longer manages researcher there")
        .with_agent("researcher")
        .with_path(vec!["agents".into(), "researcher".into(), "skills".into()])]
    );
    assert_eq!(account.agents()[0]["archived"], true);
    assert_eq!(account.skills().len(), 1, "the skill is still there");
}

#[test]
fn archives_on_remove_then_deletes_its_skills() {
    let account = FakeAccount::new();
    applied(&account);
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    let id = resource(&researcher()).id;
    provider.remove(&id, &ctx).unwrap();
    assert_eq!(
        account.calls()[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/agents/agent_test0001/archive",
            "DELETE /v1/skills/skill_test0001"
        ]
    );
    assert_eq!(
        account.agents()[0]["archived"],
        true,
        "archived, never deleted"
    );
    assert_eq!(provider.read(&id, &ctx), Ok(None));
    provider.remove(&id, &ctx).unwrap();
    assert_eq!(
        account.calls().len(),
        before + 4,
        "removing twice sends nothing more"
    );
}

#[test]
fn refuses_to_remove_one_of_two_tagged_agents() {
    let account = FakeAccount::new();
    for _ in 0..2 {
        account.create_agent(json!({ "name": "researcher", "model": "claude-opus-5-5", "metadata": { "escadre_agent": "researcher" } }));
    }
    let provider = ClaudeManagedAgents::default();
    let ctx = ctx(&account, KEY);
    let duplicate = Err(Error::from(
        Diagnostic::error(
            "claude-managed-agents/duplicate-agent",
            "2 agents in this account are tagged escadre_agent=researcher: agent_test0001, agent_test0002",
        )
        .with_fix("archive the extra ones in the account")
        .with_path(vec!["agents".into(), "researcher".into()]),
    ));
    assert_eq!(
        provider.remove(&resource(&researcher()).id, &ctx),
        duplicate
    );
    assert_eq!(
        provider.read(&resource(&researcher()).id, &ctx),
        duplicate.clone().map(|()| None)
    );
    assert_eq!(
        provider.inspect(&researcher(), &ctx),
        duplicate.clone().map(|()| vec![])
    );
    assert_eq!(provider.write(&resource(&researcher()), &ctx), duplicate);
    assert!(
        account.calls().iter().all(|c| c.starts_with("GET ")),
        "nothing archived, created or updated"
    );
}

#[test]
fn never_touches_an_agent_or_a_skill_without_its_tag() {
    let account = FakeAccount::new();
    let model = "claude-opus-5-5";
    let others = [
        json!({ "name": "researcher", "model": model }),
        json!({ "name": "researcher", "model": model, "metadata": { "escadre_agent": "Researcher" } }),
        json!({ "name": "researcher", "model": model, "metadata": { "escadre_agent": "researcher-2" } }),
        json!({ "name": "researcher", "model": model, "metadata": { "escadre-agent": "researcher" } }),
    ];
    for other in others.clone() {
        account.create_agent(other);
    }
    for label in [
        "cite-sources",
        "escadre:researcher",
        "escadre:researcher-2/cite-sources@sha256-7171133cb720613d",
        "Escadre:researcher/cite-sources@sha256-7171133cb720613d",
    ] {
        account.upload_skill(label, &[("cite-sources/SKILL.md", SKILL_MD)]);
    }
    let provider = applied(&account);
    let ctx = ctx(&account, KEY);
    let before = account.calls().len() - 2;
    assert_eq!(
        account.calls()[before..],
        ["POST /v1/skills", "POST /v1/agents"],
        "created anew"
    );
    provider.remove(&resource(&researcher()).id, &ctx).unwrap();
    assert_eq!(
        account.calls()[before + 2..],
        [
            "POST /v1/agents/agent_test0005/archive",
            "DELETE /v1/skills/skill_test0005"
        ]
    );
    let live: Vec<Value> = account
        .agents()
        .into_iter()
        .filter(|a| a["archived"] == false)
        .collect();
    assert_eq!(live.len(), others.len(), "theirs stay live");
    assert!(
        live.iter().all(|a| a["version"] == 1),
        "and are never updated"
    );
    assert_eq!(account.skills().len(), 4, "their skills stay");
}

#[test]
fn owns_only_the_ids_it_renders() {
    let account = FakeAccount::new();
    let provider = applied(&account);
    let longest = "a".repeat(63);
    for agent in ["researcher", "a", "code-review-2", longest.as_str()] {
        assert!(provider.owns(&id_of(agent)), "{agent}");
    }
    assert!(provider.owns(&resource(&researcher()).id));
    let refused: Vec<String> = [
        // The core passes the id within its account, never the located one (DECISIONS 58).
        "api://ANTHROPIC_API_KEY/claude-managed-agents://agents/researcher",
        "",
        "researcher",
        "/home/me/CLAUDE.md",
        "claude-managed-agents://agents",
        "claude-managed-agents://agents/",
        "claude-managed-agents://agents/researcher/",
        "claude-managed-agents://agents/a/b",
        "claude-managed-agents://agents/..",
        "claude-managed-agents://agents/Researcher",
        "claude-managed-agents://agents/-researcher",
        "claude-managed-agents://agents/2researcher",
        "claude-managed-agents://agents/re search",
        "claude-managed-agents://agents/re_search",
        "claude-managed-agents://agents/researcher?x=1",
        "claude-managed-agents://agent/researcher",
        "claude-managed-agents://skills/researcher",
        "CLAUDE-MANAGED-AGENTS://agents/researcher",
        "claude-code://agents/researcher",
    ]
    .into_iter()
    .map(String::from)
    .chain([format!("claude-managed-agents://agents/{longest}a")])
    .collect();
    // Refused ids never reach the account.
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    for id in refused {
        assert!(!provider.owns(&id), "{id}");
        let foreign = Error::Message(format!("{id} isn't a claude-managed-agents id"));
        assert_eq!(provider.read(&id, &ctx), Err(foreign.clone()), "{id}");
        assert_eq!(provider.remove(&id, &ctx), Err(foreign.clone()), "{id}");
        let written = Resource {
            id: id.clone(),
            ..resource(&researcher())
        };
        assert_eq!(provider.write(&written, &ctx), Err(foreign), "{id}");
    }
    assert_eq!(account.calls().len(), before, "nothing sent");
    assert_eq!(account.agents()[0]["archived"], false);
}

#[test]
fn uploads_only_the_files_render_gave() {
    let rendered = resource(&researcher());
    let document: Value = serde_json::from_str(&rendered.content).unwrap();
    // A crafted resource whose label holds the hash of a file name `render` refuses: written into
    // the part's header, it would end the quoted filename.
    let crafted = SkillSpec {
        name: "cite-sources".into(),
        files: vec![SkillFile {
            path: "SKILL.md\"\r\nContent-Type: text/html".into(),
            content: SKILL_MD.into(),
        }],
    };
    let mut forged = document.clone();
    forged["skills"][0]["display_name"] = json!(
        escadre_claude_managed_agents::skills::display_name("researcher", &crafted)
    );
    let file = |path: &str, content: &str| Upload {
        path: path.into(),
        content: content.into(),
    };
    let cases = [
        (
            canonical(&forged),
            vec![file(
                "cite-sources/SKILL.md\"\r\nContent-Type: text/html",
                SKILL_MD,
            )],
        ),
        (
            rendered.content.clone(),
            vec![file("cite-sources/SKILL.md", "changed")],
        ),
        (rendered.content.clone(), vec![]),
        (
            rendered.content.clone(),
            vec![
                file("cite-sources/SKILL.md", SKILL_MD),
                file("cite-sources/extra.md", "x"),
            ],
        ),
    ];
    for (content, uploads) in cases {
        let account = FakeAccount::new();
        let label = serde_json::from_str::<Value>(&content).unwrap()["skills"][0]["display_name"]
            .as_str()
            .unwrap()
            .to_string();
        let resource = Resource {
            content,
            uploads,
            ..rendered.clone()
        };
        assert_eq!(
            ClaudeManagedAgents::default().write(&resource, &ctx(&account, KEY)),
            Err(Error::Message(format!("{label} doesn't match its files"))),
            "{:?}",
            resource.uploads
        );
        assert!(
            account.calls().iter().all(|c| c.starts_with("GET ")),
            "nothing uploaded"
        );
    }
}

/// An account that lists `agents` and `skills` as given, and answers anything else with a `500`.
struct Listed {
    agents: Value,
    skills: Value,
    sent: Mutex<Vec<String>>,
}

impl Listed {
    fn new(agents: Value, skills: Value) -> Listed {
        Listed {
            agents,
            skills,
            sent: Mutex::new(Vec::new()),
        }
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }
}

impl HttpTransport for Listed {
    fn send(&self, request: &HttpRequest) -> escadre_provider::Result<HttpResponse> {
        let line = format!("{} {}", request.method.as_str(), request.path);
        self.sent.lock().unwrap().push(line.clone());
        let body = match line.as_str() {
            "GET /v1/agents" => json!({ "data": self.agents, "next_page": null }),
            "GET /v1/skills" => json!({ "data": self.skills, "next_page": null }),
            _ => {
                return Ok(HttpResponse {
                    status: 500,
                    headers: vec![],
                    body: vec![],
                });
            }
        };
        Ok(HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::to_vec(&body).unwrap(),
        })
    }
}

#[test]
fn refuses_listed_ids_and_versions_it_cant_send_safely() {
    let empty = FakeAccount::new();
    let tagged = |id: Value, version: Value| json!({ "id": id, "version": version, "name": "researcher", "model": "claude-opus-5-5", "metadata": { "escadre_agent": "researcher" } });
    let unreadable = Err(Error::from(Diagnostic::error(
        "claude-managed-agents/api",
        "the Claude API sent a response Escadre can't read (status 200)",
    )));
    let id = resource(&researcher()).id;
    let run = |agents: Value, skills: Value| {
        let account = Listed::new(agents, skills);
        let provider = ClaudeManagedAgents::default();
        let ctx = ProviderContext {
            http: Some(&account),
            ..ctx(&empty, KEY)
        };
        let read = provider.read(&id, &ctx);
        let removed = provider.remove(&id, &ctx);
        let written = provider.write(&resource(&researcher()), &ctx);
        assert_eq!(account.sent(), ["GET /v1/agents", "GET /v1/skills"]);
        (read, removed, written)
    };
    // An item without an id: the listing can't be used, since agents are compared by id.
    for (agents, skills) in [
        (json!([tagged(json!(""), json!(1))]), json!([])),
        (json!([tagged(Value::Null, json!(1))]), json!([])),
        (json!([tagged(json!(7), json!(1))]), json!([])),
        (json!([]), json!([{ "display_name": "theirs" }])),
    ] {
        assert_eq!(
            run(agents, skills),
            (
                unreadable.clone().map(|()| None),
                unreadable.clone(),
                unreadable.clone()
            )
        );
    }
    // Ids of its own that would take a path out of `/v1/agents` or `/v1/skills`: it reads them,
    // and refuses to write or remove before sending anything.
    let ours = json!({ "id": "../vaults/vlt_1", "display_name": "escadre:researcher/x@sha256-0", "latest_version_id": "v" });
    for (agents, skills) in [
        (
            json!([tagged(json!("../sessions/sesn_1"), json!(1))]),
            json!([]),
        ),
        (
            json!([tagged(json!("agent_1/archive"), json!(1))]),
            json!([]),
        ),
        (json!([tagged(json!("agent%2F1"), json!(1))]), json!([])),
        (json!([tagged(json!("agent_1"), json!(1))]), json!([ours])),
    ] {
        let (read, removed, written) = run(agents, skills);
        assert!(matches!(read, Ok(Some(_))), "{read:?}");
        assert_eq!((removed, written), (unreadable.clone(), unreadable.clone()));
    }
    // An update without the listed version would overwrite whatever changed meanwhile.
    for version in [json!(null), json!("1"), json!(0), json!(1.5)] {
        let account = Listed::new(json!([tagged(json!("agent_1"), version)]), json!([]));
        let ctx = ProviderContext {
            http: Some(&account),
            ..ctx(&empty, KEY)
        };
        let agent = AgentSpec {
            skills: vec![],
            ..researcher()
        };
        assert_eq!(
            ClaudeManagedAgents::default().write(&resource(&agent), &ctx),
            unreadable
        );
        assert_eq!(account.sent(), ["GET /v1/agents", "GET /v1/skills"]);
    }
}

/// A change to the JSON answer of a request.
type Edit = Box<dyn Fn(&HttpRequest, &mut Value) + Send + Sync>;

/// The fake account, with each JSON answer passed through `edit` first.
struct Edited {
    account: FakeAccount,
    edit: Edit,
}

impl Edited {
    fn new(
        account: FakeAccount,
        edit: impl Fn(&HttpRequest, &mut Value) + Send + Sync + 'static,
    ) -> Edited {
        Edited {
            account,
            edit: Box::new(edit),
        }
    }

    fn ctx(&self) -> ProviderContext<'_> {
        ProviderContext {
            http: Some(self),
            ..ctx(&self.account, KEY)
        }
    }
}

impl HttpTransport for Edited {
    fn send(&self, request: &HttpRequest) -> escadre_provider::Result<HttpResponse> {
        let mut response = self.account.send(request)?;
        if let Ok(mut answer) = serde_json::from_slice::<Value>(&response.body) {
            (self.edit)(request, &mut answer);
            response.body = serde_json::to_vec(&answer).unwrap();
        }
        Ok(response)
    }
}

/// Whether `request` creates or updates an agent.
fn saves_an_agent(request: &HttpRequest) -> bool {
    request.method == Method::Post
        && request.path.starts_with("/v1/agents")
        && !request.path.ends_with("/archive")
}

#[test]
fn keeps_every_skill_it_just_pointed_the_agent_at() {
    let unreadable = Err(Error::from(Diagnostic::error(
        "claude-managed-agents/api",
        "the Claude API sent a response Escadre can't read (status 200)",
    )));
    // An update answer without the agent's skills: nothing is deleted, the next apply cleans up.
    let account = FakeAccount::new();
    applied(&account);
    let before = account.calls().len();
    let edited = Edited::new(account, |request, answer| {
        if saves_an_agent(request) {
            answer.as_object_mut().unwrap().remove("skills");
        }
    });
    assert_eq!(
        ClaudeManagedAgents::default().write(&resource(&changed_skill()), &edited.ctx()),
        unreadable
    );
    let account = &edited.account;
    assert_eq!(
        account.calls()[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/skills",
            "POST /v1/agents/agent_test0001"
        ],
        "nothing deleted"
    );
    assert_eq!(account.skills().len(), 2);
    // A create answer without what Escadre needs to find the agent again, or to clean up.
    for member in ["skills", "metadata", "version", "id"] {
        let edited = Edited::new(FakeAccount::new(), move |request, answer| {
            if saves_an_agent(request) {
                answer.as_object_mut().unwrap().remove(member);
            }
        });
        assert_eq!(
            ClaudeManagedAgents::default().write(&resource(&researcher()), &edited.ctx()),
            unreadable,
            "{member}"
        );
        assert_eq!(
            edited.account.calls()[2..],
            ["POST /v1/skills", "POST /v1/agents"],
            "{member}: nothing deleted"
        );
        assert_eq!(edited.account.skills().len(), 1, "{member}");
    }
    // An answer listing fewer skills than were sent: the ones just sent still stay.
    let account = FakeAccount::new();
    applied(&account);
    let edited = Edited::new(account, |request, answer| {
        if saves_an_agent(request) {
            answer["skills"] = json!([]);
        }
    });
    ClaudeManagedAgents::default()
        .write(&resource(&changed_skill()), &edited.ctx())
        .unwrap();
    let account = &edited.account;
    assert_eq!(
        account.calls().last().map(String::as_str),
        Some("DELETE /v1/skills/skill_test0001"),
        "only the old one goes"
    );
    let skills = account.skills();
    assert_eq!(
        (skills.len(), skills[0]["id"].clone()),
        (1, json!("skill_test0002"))
    );
}

#[test]
fn uses_a_listing_that_holds_ids_it_never_sends() {
    // Someone else's agents and skills with ids Escadre couldn't put in a path.
    let edited = Edited::new(FakeAccount::new(), |request, answer| {
        if request.method != Method::Get {
            return;
        }
        let Some(data) = answer["data"].as_array_mut() else {
            return;
        };
        match request.path.as_str() {
            "/v1/agents" => {
                data.push(json!({ "id": "../sessions/sesn_1", "name": "theirs", "version": 1, "model": "claude-opus-5-5" }));
                data.push(json!({ "id": "agent 2", "name": "theirs", "version": 1, "model": "claude-opus-5-5", "metadata": { "escadre_agent": "researcher-2" } }));
            }
            "/v1/skills" => {
                data.push(json!({ "id": "../vaults/vlt_1", "display_name": "theirs", "latest_version_id": "v" }));
                data.push(json!({ "id": "skill%2F1", "display_name": "escadre:researcher-2/x@sha256-0", "latest_version_id": "v" }));
            }
            _ => {}
        }
    });
    let provider = ClaudeManagedAgents::default();
    let ctx = edited.ctx();
    let id = resource(&researcher()).id;
    provider.write(&resource(&researcher()), &ctx).unwrap();
    assert_eq!(provider.read(&id, &ctx), Ok(Some(DOCUMENT.into())));
    provider.remove(&id, &ctx).unwrap();
    assert_eq!(provider.take_warnings(), vec![]);
    assert_eq!(
        edited.account.calls(),
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "POST /v1/skills",
            "POST /v1/agents",
            "POST /v1/agents/agent_test0001/archive",
            "DELETE /v1/skills/skill_test0001"
        ]
    );
}

#[test]
fn refuses_a_document_missing_a_member() {
    let account = FakeAccount::new();
    let provider = applied(&account);
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    let rendered = resource(&researcher());
    let mut edited = researcher();
    edited.rights.ask.clear();
    let document: Value = serde_json::from_str(&resource(&edited).content).unwrap();
    for member in [
        "execution_identity",
        "mcp_servers",
        "model",
        "multiagent",
        "skills",
        "system",
        "tools",
    ] {
        // `tools` differs from the agent's, so its update would send `mcp_servers` with it.
        let mut without = document.clone();
        without.as_object_mut().unwrap().remove(member);
        let resource = Resource {
            content: canonical(&without),
            ..rendered.clone()
        };
        assert_eq!(
            provider.write(&resource, &ctx),
            Err(Error::Message(format!(
                "agents/researcher isn't an agent document: it has no {member}"
            ))),
            "{member}"
        );
    }
    let resource = Resource {
        content: "[]".into(),
        ..rendered.clone()
    };
    assert_eq!(
        provider.write(&resource, &ctx),
        Err(Error::Message(
            "agents/researcher isn't an agent document: it isn't an object".into()
        ))
    );
    assert_eq!(account.calls().len(), before, "nothing sent");
}

#[test]
fn refuses_a_document_with_other_members() {
    let account = FakeAccount::new();
    let provider = applied(&account);
    let ctx = ctx(&account, KEY);
    let before = account.calls().len();
    let rendered = resource(&researcher());
    let document: Value = serde_json::from_str(&rendered.content).unwrap();
    for (member, value) in [
        ("metadata", json!({ "escadre_agent": null })),
        ("name", json!("someone else")),
        ("version", json!(1)),
        ("description", json!("x")),
        ("unknown", json!(true)),
    ] {
        let mut with = document.clone();
        with[member] = value;
        let resource = Resource {
            content: canonical(&with),
            ..rendered.clone()
        };
        assert_eq!(
            provider.write(&resource, &ctx),
            Err(Error::Message(format!(
                "agents/researcher isn't an agent document: it shouldn't have {member}"
            ))),
            "{member}"
        );
    }
    assert_eq!(account.calls().len(), before, "nothing sent");
    assert_eq!(
        account.agents()[0]["metadata"],
        json!({ "escadre_agent": "researcher" })
    );
}

#[test]
fn deletes_skills_only_after_a_real_archive() {
    let unreadable = Err(Error::from(Diagnostic::error(
        "claude-managed-agents/api",
        "the Claude API sent a response Escadre can't read (status 200)",
    )));
    for archived_at in [Some(Value::Null), Some(json!(7)), None] {
        let account = FakeAccount::new();
        applied(&account);
        let edited = Edited::new(account, move |request, answer| {
            if request.path.ends_with("/archive") {
                let answer = answer.as_object_mut().unwrap();
                match &archived_at {
                    Some(value) => answer.insert("archived_at".into(), value.clone()),
                    None => answer.remove("archived_at"),
                };
            }
        });
        let provider = ClaudeManagedAgents::default();
        assert_eq!(
            provider.remove(&resource(&researcher()).id, &edited.ctx()),
            unreadable
        );
        let calls = edited.account.calls();
        assert_eq!(
            calls.last().map(String::as_str),
            Some("POST /v1/agents/agent_test0001/archive"),
            "nothing deleted"
        );
        assert_eq!(edited.account.skills().len(), 1);
    }
}

#[test]
fn never_takes_an_upload_answer_for_a_skill_already_listed() {
    let account = FakeAccount::new();
    let (theirs, _) = account.upload_skill("theirs", &[("theirs/SKILL.md", SKILL_MD)]);
    // The upload answer names someone else's skill instead of the one just uploaded.
    let named = theirs.clone();
    let edited = Edited::new(account, move |request, answer| {
        if request.method == Method::Post && request.path == "/v1/skills" {
            answer["id"] = json!(named);
        }
    });
    let provider = ClaudeManagedAgents::default();
    let ctx = edited.ctx();
    assert_eq!(
        provider.write(&resource(&researcher()), &ctx),
        Err(Error::from(Diagnostic::error(
            "claude-managed-agents/api",
            "the Claude API sent a response Escadre can't read (status 200)",
        )))
    );
    // Removing the agent later in the same command leaves that skill alone.
    provider.remove(&resource(&researcher()).id, &ctx).unwrap();
    let skills = edited.account.skills();
    assert!(
        skills.iter().any(|s| s["id"] == json!(theirs)),
        "theirs is still there"
    );
    assert!(
        edited
            .account
            .calls()
            .iter()
            .all(|c| !c.starts_with("DELETE ")),
        "nothing deleted"
    );
}

#[test]
fn deletes_a_leftover_skill_when_nothing_else_differs() {
    // An earlier write couldn't delete the old skill.
    let account = FakeAccount::new();
    applied(&account);
    account.fail(Method::Delete, "/v1/skills/", 500, "internal error");
    let earlier = ClaudeManagedAgents::default();
    earlier
        .write(&resource(&changed_skill()), &ctx(&account, KEY))
        .unwrap();
    assert_eq!(earlier.take_warnings().len(), 1);
    // Someone else's skill, and another agent's: never this agent's to delete.
    for label in [
        "cite-sources",
        "escadre:researcher-2/cite-sources@sha256-7171133cb720613d",
    ] {
        account.upload_skill(label, &[("cite-sources/SKILL.md", SKILL_MD)]);
    }
    // The requests of one command's write of the agent as it already is.
    let write = |provider: &ClaudeManagedAgents| {
        let before = account.calls().len();
        provider
            .write(&resource(&changed_skill()), &ctx(&account, KEY))
            .unwrap();
        account.calls()[before..].to_vec()
    };
    let listing = [
        "GET /v1/agents?limit=100",
        "GET /v1/skills?source=custom&limit=100",
    ];
    let delete = [&listing[..], &["DELETE /v1/skills/skill_test0001"]].concat();
    // The next write has nothing to send, and tries again; a failure is a warning again.
    account.fail(Method::Delete, "/v1/skills/", 500, "internal error");
    let provider = ClaudeManagedAgents::default();
    assert_eq!(write(&provider), delete);
    assert_eq!(
        provider.take_warnings(),
        [Diagnostic::warning(
            "claude-managed-agents/cleanup",
            "couldn't delete the old skill escadre:researcher/cite-sources@sha256-7171133cb720613d (skill_test0001): the Claude API answered 500 api_error: internal error (request req_test500)"
        )
        .with_fix("delete it in the account; the next apply tries again")
        .with_agent("researcher")
        .with_path(vec!["agents".into(), "researcher".into(), "skills".into()])]
    );
    // The one after deletes it, and only it.
    let provider = ClaudeManagedAgents::default();
    assert_eq!(write(&provider), delete);
    assert_eq!(provider.take_warnings(), vec![]);
    let ids: Vec<Value> = account.skills().iter().map(|s| s["id"].clone()).collect();
    assert_eq!(
        ids,
        ["skill_test0002", "skill_test0003", "skill_test0004"],
        "the skill the agent uses, theirs and the other agent's stay"
    );
    // With nothing left over, nothing is sent.
    assert_eq!(write(&ClaudeManagedAgents::default()), listing);
    assert_eq!(account.agents()[0]["version"], 2, "the agent is untouched");
}

#[test]
fn deletes_nothing_when_the_listing_leaves_out_the_agents_skills() {
    let bare = AgentSpec {
        skills: vec![],
        ..researcher()
    };
    let account = FakeAccount::new();
    ClaudeManagedAgents::default()
        .write(&resource(&bare), &ctx(&account, KEY))
        .unwrap();
    // A skill an earlier write of the agent left behind.
    account.upload_skill(
        "escadre:researcher/cite-sources@sha256-7171133cb720613d",
        &[("cite-sources/SKILL.md", SKILL_MD)],
    );
    // Without its skills, the agent reads as using none, so there is nothing to send; but
    // nothing says which skills it uses, so none goes.
    let edited = Edited::new(account, |request, answer| {
        if request.method == Method::Get && request.path == "/v1/agents" {
            for agent in answer["data"].as_array_mut().into_iter().flatten() {
                agent.as_object_mut().unwrap().remove("skills");
            }
        }
    });
    let account = &edited.account;
    let before = account.calls().len();
    ClaudeManagedAgents::default()
        .write(&resource(&bare), &edited.ctx())
        .unwrap();
    assert_eq!(
        account.calls()[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100"
        ],
        "nothing deleted"
    );
    // Listed with its skills, the agent uses none: the leftover goes.
    let before = account.calls().len();
    ClaudeManagedAgents::default()
        .write(&resource(&bare), &ctx(account, KEY))
        .unwrap();
    assert_eq!(
        account.calls()[before..],
        [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
            "DELETE /v1/skills/skill_test0001"
        ]
    );
}

/// A write or a remove through a provider.
type Change = dyn Fn(&ClaudeManagedAgents, &ProviderContext) -> escadre_provider::Result<()>;

#[test]
fn keeps_every_skill_a_live_agent_uses() {
    // Your own agent, or one another Escadre state manages, pointed by hand at a skill of
    // researcher's: every cleanup leaves it while that agent uses it.
    for metadata in [json!({}), json!({ "escadre_agent": "writer" })] {
        let account = FakeAccount::new();
        applied(&account);
        // An earlier write replaced the skill, and couldn't delete the old one.
        account.fail(Method::Delete, "/v1/skills/", 500, "internal error");
        let earlier = ClaudeManagedAgents::default();
        earlier
            .write(&resource(&changed_skill()), &ctx(&account, KEY))
            .unwrap();
        assert_eq!(earlier.take_warnings().len(), 1);
        let used = json!([{ "skill_id": "skill_test0001", "type": "custom", "version": "skver_test0001" }]);
        let other = account.create_agent(json!({
            "name": "writer",
            "model": "claude-opus-5-5",
            "metadata": metadata,
            "skills": used,
        }));
        let listing = [
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100",
        ];
        // One command's write or remove, and the requests it sent.
        let run = |change: &Change| {
            let before = account.calls().len();
            let provider = ClaudeManagedAgents::default();
            change(&provider, &ctx(&account, KEY)).unwrap();
            assert_eq!(provider.take_warnings(), vec![], "{metadata}");
            account.calls()[before..].to_vec()
        };
        // A write with nothing to send.
        assert_eq!(
            run(&|p, ctx| p.write(&resource(&changed_skill()), ctx)),
            listing,
            "{metadata}"
        );
        // A write that replaces the skill again.
        assert_eq!(
            run(&|p, ctx| p.write(&resource(&researcher()), ctx)),
            [
                &listing[..],
                &[
                    "POST /v1/skills",
                    "POST /v1/agents/agent_test0001",
                    "DELETE /v1/skills/skill_test0002"
                ]
            ]
            .concat(),
            "{metadata}"
        );
        // A remove.
        assert_eq!(
            run(&|p, ctx| p.remove(&resource(&researcher()).id, ctx)),
            [
                &listing[..],
                &[
                    "POST /v1/agents/agent_test0001/archive",
                    "DELETE /v1/skills/skill_test0003"
                ]
            ]
            .concat(),
            "{metadata}"
        );
        let skills: Vec<Value> = account.skills().iter().map(|s| s["id"].clone()).collect();
        assert_eq!(skills, [json!("skill_test0001")], "{metadata}");
        let agents = account.agents();
        let other = agents.iter().find(|a| a["id"] == other).unwrap();
        assert_eq!(
            (&other["archived"], &other["version"], &other["skills"]),
            (&json!(false), &json!(1), &used),
            "{metadata}"
        );
    }
}

#[test]
fn builds_only_paths_the_transport_forwards() {
    // A create, an update, a skill replaced with its old one deleted, then a remove.
    let account = FakeAccount::new();
    applied(&account);
    let ctx = ctx(&account, KEY);
    let mut edited = changed_skill();
    edited.role = "Research faster.\n".into();
    ClaudeManagedAgents::default()
        .write(&resource(&edited), &ctx)
        .unwrap();
    ClaudeManagedAgents::default()
        .remove(&resource(&edited).id, &ctx)
        .unwrap();
    let requests = account.requests();
    let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/v1/agents",
            "/v1/skills",
            "/v1/skills",
            "/v1/agents",
            "/v1/agents",
            "/v1/skills",
            "/v1/skills",
            "/v1/agents/agent_test0001",
            "/v1/skills/skill_test0001",
            "/v1/agents",
            "/v1/skills",
            "/v1/agents/agent_test0001/archive",
            "/v1/skills/skill_test0002"
        ]
    );
    for request in &requests {
        assert!(is_forwardable(request), "{request:?}");
    }
}
