//! The agent document, rights and skill uploads (M6 spec §5.2 to §5.6, §9).

mod common;

use common::{DOCUMENT, SKILL_MD, mcp, path, researcher, skill, url_tool};
use escadre_claude_managed_agents::skills::{display_name, hash, multipart};
use escadre_claude_managed_agents::testing::FakeAccount;
use escadre_claude_managed_agents::{AGENTS_BETA, ANTHROPIC_VERSION, ClaudeManagedAgents};
use escadre_provider::http::{HttpRequest, HttpTransport, Method};
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, Error, HostInfo, Provider, Resource, Right, Rights,
    SkillFile, ToolSpec, Upload,
};
use indexmap::IndexMap;
use serde_json::{Value, json};

fn render(agent: &AgentSpec) -> Resource {
    let mut resources = ClaudeManagedAgents::default()
        .render(agent, &HostInfo::default())
        .unwrap();
    assert_eq!(resources.len(), 1, "one resource per agent");
    resources.remove(0)
}

fn document(agent: &AgentSpec) -> Value {
    serde_json::from_str(&render(agent).content).unwrap()
}

#[test]
fn renders_the_spec_example_byte_for_byte() {
    let resource = render(&researcher());
    assert_eq!(resource.id, "claude-managed-agents://agents/researcher");
    assert_eq!(resource.label, "agents/researcher");
    assert_eq!(resource.channel, None);
    assert_eq!(resource.content, DOCUMENT);
    assert_eq!(
        resource.uploads,
        [Upload {
            path: "cite-sources/SKILL.md".into(),
            content: SKILL_MD.into()
        }]
    );
    assert_eq!(hash(&researcher().skills[0]), "7171133cb720613d");
}

#[test]
fn uploads_a_skill_as_the_spec_example_shows() {
    let agent = researcher();
    let label = display_name("researcher", &agent.skills[0]);
    let (boundary, body) = multipart(&label, "7171133cb720613d", &render(&agent).uploads);
    assert_eq!(boundary, "escadre-7171133cb720613d");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "--escadre-7171133cb720613d\r\nContent-Disposition: form-data; name=\"display_name\"\r\n\r\nescadre:researcher/cite-sources@sha256-7171133cb720613d\r\n--escadre-7171133cb720613d\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite-sources/SKILL.md\"\r\nContent-Type: application/octet-stream\r\n\r\n---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n\nLink every claim to the page it comes from.\n\r\n--escadre-7171133cb720613d--\r\n"
    );
}

#[test]
fn extends_the_boundary_until_no_file_holds_it() {
    let files = [
        Upload {
            path: "x/SKILL.md".into(),
            content: "see --escadre-0123 and escadre-0123-1".into(),
        },
        Upload {
            path: "x/b.md".into(),
            content: "".into(),
        },
    ];
    let (boundary, body) = multipart("escadre:a/x@sha256-0123", "0123", &files);
    assert_eq!(boundary, "escadre-0123-2");
    let body = String::from_utf8(body).unwrap();
    assert!(body.ends_with("filename=\"x/b.md\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n--escadre-0123-2--\r\n"));
}

/// The settings of the agent toolset, by tool, with `rights`.
fn built_ins(rights: Rights) -> Vec<(String, Value)> {
    let agent = AgentSpec {
        rights,
        ..researcher()
    };
    let toolset = document(&agent)["tools"][0].clone();
    assert_eq!(
        toolset["default_config"],
        json!({ "enabled": true, "permission_policy": { "type": "always_allow" } })
    );
    toolset["configs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let mut setting = c.clone();
            let name = setting.as_object_mut().unwrap().remove("name").unwrap();
            (name.as_str().unwrap().to_string(), setting)
        })
        .collect()
}

#[test]
fn maps_every_right_and_never_widens_an_unlisted_one() {
    let off = json!({ "enabled": false });
    let ask = json!({ "enabled": true, "permission_policy": { "type": "always_ask" } });
    let allow = json!({ "enabled": true, "permission_policy": { "type": "always_allow" } });
    let only = |pairs: &[(&str, &Value)]| -> Vec<(String, Value)> {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), (*v).clone()))
            .collect()
    };
    // Nothing listed: reads allowed, web search off, the rest asks.
    let unlisted = only(&[
        ("bash", &ask),
        ("edit", &ask),
        ("web_fetch", &ask),
        ("web_search", &off),
        ("write", &ask),
    ]);
    assert_eq!(built_ins(Rights::default()), unlisted);
    let builtin = |right| Right::Builtin(right);
    for (right, tools) in [
        (BuiltinRight::Shell, &["bash"][..]),
        (BuiltinRight::FilesRead, &["glob", "grep", "read"][..]),
        (BuiltinRight::FilesWrite, &["edit", "write"][..]),
        (BuiltinRight::WebFetch, &["web_fetch"][..]),
        (BuiltinRight::WebSearch, &["web_search"][..]),
    ] {
        for (level, setting) in [("allow", &allow), ("ask", &ask), ("deny", &off)] {
            let mut rights = Rights::default();
            match level {
                "allow" => rights.allow.push(builtin(right)),
                "ask" => rights.ask.push(builtin(right)),
                _ => rights.deny.push(builtin(right)),
            }
            let mut expected: Vec<(String, Value)> = unlisted
                .iter()
                .filter(|(name, _)| !tools.contains(&name.as_str()))
                .cloned()
                .collect();
            if *setting != allow {
                expected.extend(tools.iter().map(|t| (t.to_string(), setting.clone())));
            }
            expected.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(built_ins(rights), expected, "{} {level}", right.as_str());
        }
    }
}

#[test]
fn sets_each_mcp_toolset_from_its_wildcard_and_drops_a_denied_server() {
    let agent = |rights: Rights| AgentSpec {
        tools: vec![
            url_tool("zeta", "https://Zeta.example:443/mcp/", &[]),
            url_tool("docs", "https://mcp.example.com/mcp", &[]),
            url_tool("gone", "https://gone.example/mcp", &[]),
        ],
        rights,
        skills: vec![],
        ..researcher()
    };
    let doc = document(&agent(Rights {
        allow: vec![mcp("zeta", "*")],
        ask: vec![mcp("zeta", "write")],
        deny: vec![mcp("gone", "*"), mcp("docs", "delete")],
    }));
    assert_eq!(
        doc["mcp_servers"],
        json!([
            { "name": "docs", "type": "url", "url": "https://mcp.example.com/mcp" },
            { "name": "zeta", "type": "url", "url": "https://zeta.example/mcp" }
        ])
    );
    assert_eq!(
        doc["tools"][1],
        json!({ "configs": [{ "enabled": false, "name": "delete" }], "default_config": { "enabled": true, "permission_policy": { "type": "always_ask" } }, "mcp_server_name": "docs", "type": "mcp_toolset" })
    );
    assert_eq!(
        doc["tools"][2],
        json!({ "configs": [{ "enabled": true, "name": "write", "permission_policy": { "type": "always_ask" } }], "default_config": { "enabled": true, "permission_policy": { "type": "always_allow" } }, "mcp_server_name": "zeta", "type": "mcp_toolset" })
    );
    assert_eq!(
        doc["tools"].as_array().unwrap().len(),
        3,
        "gone is left out"
    );
    let asked = document(&agent(Rights {
        ask: vec![mcp("docs", "*")],
        allow: vec![mcp("docs", "search")],
        ..Rights::default()
    }));
    assert_eq!(
        asked["tools"][1]["default_config"]["permission_policy"]["type"],
        "always_ask"
    );
    assert_eq!(asked["tools"][1]["configs"][0]["name"], "search");
}

#[test]
fn keeps_the_role_without_trailing_newlines_and_sorts_skills_and_servers() {
    let agent = AgentSpec {
        role: "Research.\n\nCite.\n\n\n".into(),
        skills: vec![skill("zebra", SKILL_MD), skill("alpha", SKILL_MD)],
        tools: vec![],
        rights: Rights::default(),
        ..researcher()
    };
    let doc = document(&agent);
    assert_eq!(doc["system"], "Research.\n\nCite.");
    let labels: Vec<&str> = doc["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["display_name"].as_str().unwrap())
        .collect();
    let h = hash(&skill("alpha", SKILL_MD));
    assert_eq!(
        h, "7171133cb720613d",
        "the files, not the folder, name the hash"
    );
    assert_eq!(
        labels,
        [
            format!("escadre:researcher/alpha@sha256-{h}"),
            format!("escadre:researcher/zebra@sha256-{h}")
        ]
    );
    assert_eq!(doc["mcp_servers"], json!([]));
    assert_eq!(doc["tools"].as_array().unwrap().len(), 1);
    let paths: Vec<String> = render(&agent).uploads.into_iter().map(|u| u.path).collect();
    assert_eq!(paths, ["zebra/SKILL.md", "alpha/SKILL.md"], "agent order");
}

#[test]
fn changes_the_label_when_a_skill_file_changes() {
    let a = hash(&skill("cite-sources", SKILL_MD));
    let b = hash(&skill("cite-sources", &SKILL_MD.replace("every", "each")));
    assert_ne!(a, b);
    assert_eq!(a.len(), 16);
}

#[test]
fn renders_the_same_document_whatever_order_escadre_yaml_lists_things_in() {
    let mut agent = researcher();
    agent.skills.push(skill("alpha", SKILL_MD));
    agent
        .tools
        .push(url_tool("zeta", "https://zeta.example/mcp", &[]));
    agent.rights.deny.push(mcp("zeta", "delete"));
    agent.rights.allow.push(mcp("zeta", "read"));
    let mut reversed = agent.clone();
    reversed.skills.reverse();
    reversed.tools.reverse();
    for list in [
        &mut reversed.rights.allow,
        &mut reversed.rights.ask,
        &mut reversed.rights.deny,
    ] {
        list.reverse();
    }
    assert_eq!(render(&reversed).content, render(&agent).content);
    assert_eq!(render(&agent).content, render(&agent).content);
}

/// What `render` refuses, as the diagnostic it gives.
fn refusal(agent: &AgentSpec) -> Diagnostic {
    match ClaudeManagedAgents::default().render(agent, &HostInfo::default()) {
        Err(Error::Diagnostic(d)) => *d,
        Err(Error::Message(m)) => panic!("refused without a diagnostic: {m}"),
        Ok(resources) => panic!("rendered {} resources", resources.len()),
    }
}

#[test]
fn never_sends_a_header_value_or_a_variable() {
    // M6 spec §5.5, §8: a tool keeps its name and url only, and a bearer header is a vault's.
    let content = render(&researcher()).content;
    for sent in ["Authorization", "Bearer", "DOCS_TOKEN", "${", "headers"] {
        assert!(!content.contains(sent), "{sent} is sent");
    }
    // A tool that needs a header value, a variable or a command isn't rendered either, even
    // though `check` stops it first.
    let with = |tool: ToolSpec| AgentSpec {
        tools: vec![tool],
        ..researcher()
    };
    let stdio = ToolSpec::Stdio {
        name: "docs".into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::from([("DOCS_TOKEN".to_string(), "docs-test-canary".to_string())]),
    };
    for (agent, code, at) in [
        (
            with(url_tool("docs", "https://mcp.example.com/${TENANT}", &[])),
            "variable",
            &["tools", "docs", "url"][..],
        ),
        (
            with(url_tool(
                "docs",
                "https://mcp.example.com/mcp",
                &[("X-Team", "xteam-test-canary")],
            )),
            "tool-headers",
            &["tools", "docs", "headers", "X-Team"][..],
        ),
        (
            with(url_tool(
                "docs",
                "https://mcp.example.com/mcp",
                &[("Authorization", "Bearer docs-test-canary")],
            )),
            "tool-headers",
            &["tools", "docs", "headers", "Authorization"][..],
        ),
        (with(stdio.clone()), "stdio-tool", &["tools", "docs"][..]),
    ] {
        let d = refusal(&agent);
        assert_eq!(d.code, format!("claude-managed-agents/{code}"));
        assert_eq!(d.agent.as_deref(), Some("researcher"));
        assert_eq!(d.path, path(at), "{code}");
        let shown = format!("{} {:?}", d.message, d.fix);
        assert!(!shown.contains("test-canary"), "{code} shows a value");
    }
    // A tool a `<tool>.*` deny leaves out reaches nothing, so it's simply not there.
    let mut left_out = with(stdio);
    left_out.rights.deny.push(mcp("docs", "*"));
    let content = render(&left_out).content;
    assert!(!content.contains("docs") && !content.contains("test-canary"));
}

/// Creates `agent` in `account` as `write` will (M6 spec §5.7, §9): each skill uploaded as
/// `multipart` builds it, then the document with each skill as its pinned reference, plus `name`
/// and `metadata`. Returns what the fake answered to each request that it refused.
fn create(account: &FakeAccount, agent: &AgentSpec) -> Vec<(u16, Value)> {
    let resource = render(agent);
    let mut refused = Vec::new();
    let mut answer = |request: HttpRequest| -> Value {
        let response = account.send(&request).unwrap();
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        if response.status != 200 {
            refused.push((response.status, body.clone()));
        }
        body
    };
    let headers = |extra: &[(&str, String)]| -> Vec<(String, String)> {
        [
            ("anthropic-version", ANTHROPIC_VERSION.to_string()),
            ("accept", "application/json".to_string()),
        ]
        .iter()
        .chain(extra)
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
    };
    let mut references = Vec::new();
    for s in &agent.skills {
        let label = display_name(&agent.name, s);
        let prefix = format!("{}/", s.name);
        let files: Vec<Upload> = resource
            .uploads
            .iter()
            .filter(|u| u.path.starts_with(&prefix))
            .cloned()
            .collect();
        let (boundary, body) = multipart(&label, &hash(s), &files);
        let skill = answer(HttpRequest {
            method: Method::Post,
            path: "/v1/skills".into(),
            query: vec![],
            headers: headers(&[(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )]),
            body,
        });
        references.push((
            label,
            json!({ "skill_id": skill["id"], "type": "custom", "version": skill["latest_version_id"] }),
        ));
    }
    let mut body: Value = serde_json::from_str(&resource.content).unwrap();
    for entry in body["skills"].as_array_mut().unwrap() {
        let (_, reference) = references
            .iter()
            .find(|(label, _)| entry["display_name"] == label.as_str())
            .unwrap();
        *entry = reference.clone();
    }
    body["name"] = json!(agent.name);
    body["metadata"] = json!({ "escadre_agent": agent.name });
    answer(HttpRequest {
        method: Method::Post,
        path: "/v1/agents".into(),
        query: vec![],
        headers: headers(&[
            ("anthropic-beta", AGENTS_BETA.to_string()),
            ("content-type", "application/json".to_string()),
        ]),
        body: serde_json::to_vec(&body).unwrap(),
    });
    refused
}

#[test]
fn renders_documents_and_uploads_the_api_takes() {
    let mut agents = vec![
        researcher(),
        AgentSpec {
            rights: Rights::default(),
            ..researcher()
        },
    ];
    for right in BuiltinRight::ALL {
        for level in 0..3 {
            let mut rights = Rights::default();
            [&mut rights.allow, &mut rights.ask, &mut rights.deny][level]
                .push(Right::Builtin(right));
            agents.push(AgentSpec {
                rights,
                ..researcher()
            });
        }
    }
    agents.push(AgentSpec {
        tools: vec![
            url_tool("zeta", "https://Zeta.example:443/mcp/", &[]),
            url_tool("docs", "https://mcp.example.com/mcp", &[]),
            url_tool("gone", "https://gone.example/mcp", &[]),
        ],
        rights: Rights {
            allow: vec![mcp("zeta", "*")],
            ask: vec![mcp("zeta", "write"), mcp("docs", "*")],
            deny: vec![mcp("gone", "*"), mcp("docs", "delete")],
        },
        ..researcher()
    });
    agents.push(AgentSpec {
        tools: (0..20)
            .map(|i| url_tool(&format!("t{i}"), &format!("https://t{i}.example/mcp"), &[]))
            .collect(),
        ..researcher()
    });
    let mut bundle = skill("helper", SKILL_MD);
    bundle.files.push(SkillFile {
        path: "scripts/run.sh".into(),
        content: "echo ok\n".into(),
    });
    agents.push(AgentSpec {
        role: String::new(),
        skills: vec![skill("zebra", SKILL_MD), bundle, skill("alpha", SKILL_MD)],
        tools: vec![],
        ..researcher()
    });
    for agent in &agents {
        let account = FakeAccount::new();
        assert_eq!(create(&account, agent), vec![], "{:?}", agent.rights);
        assert_eq!(account.agents().len(), 1);
        assert_eq!(account.skills().len(), agent.skills.len());
    }
}

#[test]
fn no_skill_name_can_inject_a_part_header() {
    // A folder or file name lands in a quoted `filename` parameter (M6 spec §5.7): `render`
    // refuses every one that could end it or start a line, and every other one reaches the account
    // exactly as named, one part per file.
    let refused: Vec<char> = (0..0x20)
        .chain([0x7f])
        .chain(0x80..0xa0)
        .chain([0x2028, 0x2029, u32::from('"'), u32::from('\\')])
        .filter_map(char::from_u32)
        .collect();
    let taken = [' ', '\'', ';', '=', '%', ':', '-', 'é', '\u{a0}'];
    for c in refused.iter().chain(&taken) {
        for (folder, file) in [
            (format!("a{c}b"), "notes.md".to_string()),
            ("ok".to_string(), format!("a{c}b.md")),
            (
                format!("x\"; filename=\"y{c}"),
                format!("z\r\nContent-Type: text/html\r\n\r\n--escadre-{c}"),
            ),
        ] {
            let mut bundle = skill(&folder, SKILL_MD);
            bundle.files.push(SkillFile {
                path: file.clone(),
                content: "notes\n".into(),
            });
            let agent = AgentSpec {
                skills: vec![bundle],
                ..researcher()
            };
            let shown = c.escape_unicode();
            let unsafe_name = folder
                .chars()
                .chain(file.chars())
                .any(|n| refused.contains(&n));
            match ClaudeManagedAgents::default().render(&agent, &HostInfo::default()) {
                Err(Error::Diagnostic(d)) => {
                    assert!(unsafe_name, "{shown} refused");
                    assert_eq!(d.code, "claude-managed-agents/skill-path", "{shown}");
                }
                Err(Error::Message(m)) => panic!("{shown}: {m}"),
                Ok(resources) => {
                    assert!(!unsafe_name, "{shown} rendered");
                    let uploads = &resources[0].uploads;
                    let label = display_name("researcher", &agent.skills[0]);
                    let (boundary, body) = multipart(&label, &hash(&agent.skills[0]), uploads);
                    let text = String::from_utf8(body.clone()).unwrap();
                    assert_eq!(
                        text.matches("\r\nContent-Disposition: ").count(),
                        1 + uploads.len(),
                        "{shown}: one part per file"
                    );
                    assert_eq!(
                        text.matches(&format!("--{boundary}")).count(),
                        2 + uploads.len(),
                        "{shown}"
                    );
                    let account = FakeAccount::new();
                    let response = account
                        .send(&HttpRequest {
                            method: Method::Post,
                            path: "/v1/skills".into(),
                            query: vec![],
                            headers: vec![
                                ("anthropic-version".into(), ANTHROPIC_VERSION.into()),
                                ("accept".into(), "application/json".into()),
                                (
                                    "content-type".into(),
                                    format!("multipart/form-data; boundary={boundary}"),
                                ),
                            ],
                            body,
                        })
                        .unwrap();
                    assert_eq!(response.status, 200, "{shown}");
                    let id = account.skills()[0]["id"].as_str().unwrap().to_string();
                    let files: Vec<(String, String)> = uploads
                        .iter()
                        .map(|u| (u.path.clone(), u.content.clone()))
                        .collect();
                    assert_eq!(account.skill_files(&id), files, "{shown}");
                }
            }
        }
    }
}

#[test]
fn reads_front_matter_keys_as_the_fake_account_does() {
    // `check` and the fake read quoted and spaced keys alike, so what passes `plan` uploads, and
    // a name or description `check` refuses, the fake refuses too.
    for (front, taken) in [
        ("\"name\": cite-sources\n'description' : Cite.", true),
        ("name : cite-sources\ndescription: Cite.", true),
        ("\"name\": Cite Sources\ndescription: Cite.", false),
        ("name: cite-sources\n'description': <b>Cite.</b>", false),
    ] {
        let agent = AgentSpec {
            skills: vec![skill("cite-sources", &format!("---\n{front}\n---\n"))],
            ..researcher()
        };
        let passes = !ClaudeManagedAgents::default()
            .check(&agent)
            .iter()
            .any(|d| d.is_error());
        assert_eq!(passes, taken, "check: {front}");
        let account = FakeAccount::new();
        let label = display_name("researcher", &agent.skills[0]);
        let (boundary, body) = multipart(&label, &hash(&agent.skills[0]), &render(&agent).uploads);
        let response = account
            .send(&HttpRequest {
                method: Method::Post,
                path: "/v1/skills".into(),
                query: vec![],
                headers: vec![
                    ("anthropic-version".into(), ANTHROPIC_VERSION.into()),
                    ("accept".into(), "application/json".into()),
                    (
                        "content-type".into(),
                        format!("multipart/form-data; boundary={boundary}"),
                    ),
                ],
                body,
            })
            .unwrap();
        assert_eq!(response.status == 200, taken, "fake: {front}");
    }
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "multipart takes only the uploads render gives")]
fn writes_only_names_render_accepts_into_a_body() {
    let files = [Upload {
        path: "x/a\"b.md".into(),
        content: String::new(),
    }];
    multipart("escadre:a/x@sha256-0123", "0123", &files);
}
