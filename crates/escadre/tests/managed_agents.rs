//! `provider: claude-managed-agents` end to end against the fake server (M6 spec §9, §10).

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use common::Fleet;
use common::sweep::{Canaries, assert_no_canary};
use escadre_claude_managed_agents::testing::{
    FakeAccount, FakeServer, call_line, serve, serve_workspaces,
};
use escadre_core::hash_content;
use escadre_provider::http::{HttpRequest, Method};
use serde_json::{Value, json};

/// §9's `escadre.yaml`.
const CONFIG: &str = "version: 1\ntools:\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n\nagents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./roles/researcher.md\n    skills: [./skills/cite-sources]\n    tools: [docs]\n    rights:\n      allow: [files.read, web.search, docs.search]\n      ask: [web.fetch]\n      deny: [shell, files.write]\n";
const ROLE: &str = "You research questions and cite your sources.\n";
const SKILL_MD: &str = "---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n\nLink every claim to the page it comes from.\n";
/// The canary key of the default account, and the key of `prod`.
const KEY: &str = "sk-ant-canary-5e1b7c";
const PROD_KEY: &str = "sk-ant-prod-0a1b2c";
/// No output, state or `ssh` log may show either key.
const SWEEP: Canaries = Canaries {
    values: &[
        ("ANTHROPIC_API_KEY", KEY),
        ("PROD_ANTHROPIC_API_KEY", PROD_KEY),
    ],
    through_dotenv: false,
};

/// §9's `plan` stderr.
const WARNINGS: &str = "  ! researcher: claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the Authorization header of tools.docs  escadre.yaml:6:7
    → add a static_bearer credential for https://mcp.example.com/mcp to the vault your sessions use
  ! researcher: Escadre's claude-managed-agents support for rights, which a session can override, is experimental  escadre.yaml:15:5
    → start sessions with the agent's id and no agent_with_overrides, so they use its latest version
  ! researcher: Escadre's claude-managed-agents support for custom skills is experimental  escadre.yaml:13:5
    → after apply, check that researcher lists cite-sources in the account
";
/// §9's `plan` stdout.
const PLAN: &str = "\n  + researcher  claude-managed-agents  create\n      + allow  files.read\n      + allow  web.search\n      + allow  docs.search\n      + ask    web.fetch\n      + deny   shell\n      + deny   files.write\n\n  1 to create\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";

/// §9's resource content.
const DOCUMENT: &str = "{\n  \"execution_identity\": {\n    \"type\": \"service_account\"\n  },\n  \"mcp_servers\": [\n    {\n      \"name\": \"docs\",\n      \"type\": \"url\",\n      \"url\": \"https://mcp.example.com/mcp\"\n    }\n  ],\n  \"model\": \"claude-opus-5-5\",\n  \"multiagent\": null,\n  \"skills\": [\n    {\n      \"display_name\": \"escadre:researcher/cite-sources@sha256-7171133cb720613d\",\n      \"type\": \"custom\"\n    }\n  ],\n  \"system\": \"You research questions and cite your sources.\",\n  \"tools\": [\n    {\n      \"configs\": [\n        {\n          \"enabled\": false,\n          \"name\": \"bash\"\n        },\n        {\n          \"enabled\": false,\n          \"name\": \"edit\"\n        },\n        {\n          \"enabled\": true,\n          \"name\": \"web_fetch\",\n          \"permission_policy\": {\n            \"type\": \"always_ask\"\n          }\n        },\n        {\n          \"enabled\": false,\n          \"name\": \"write\"\n        }\n      ],\n      \"default_config\": {\n        \"enabled\": true,\n        \"permission_policy\": {\n          \"type\": \"always_allow\"\n        }\n      },\n      \"type\": \"agent_toolset_20260401\"\n    },\n    {\n      \"configs\": [\n        {\n          \"enabled\": true,\n          \"name\": \"search\",\n          \"permission_policy\": {\n            \"type\": \"always_allow\"\n          }\n        }\n      ],\n      \"default_config\": {\n        \"enabled\": true,\n        \"permission_policy\": {\n          \"type\": \"always_ask\"\n        }\n      },\n      \"mcp_server_name\": \"docs\",\n      \"type\": \"mcp_toolset\"\n    }\n  ]\n}";

/// A project with `config`, §9's role and skill, and the fake `ssh`, which no command here may
/// run.
fn managed(config: &str) -> Fleet {
    let f = Fleet::new(config);
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/researcher.md"), ROLE).unwrap();
    std::fs::create_dir_all(f.project.path("skills/cite-sources")).unwrap();
    std::fs::write(f.project.path("skills/cite-sources/SKILL.md"), SKILL_MD).unwrap();
    f
}

/// `escadre` reaching the fake server, without a key.
fn keyless(f: &Fleet, server: &FakeServer) -> assert_cmd::Command {
    let mut cmd = f.escadre();
    cmd.env("ESCADRE_ANTHROPIC_BASE_URL", server.url());
    cmd
}

/// `escadre` with the default key and the fake server.
fn escadre(f: &Fleet, server: &FakeServer) -> assert_cmd::Command {
    let mut cmd = keyless(f, server);
    cmd.env("ANTHROPIC_API_KEY", KEY);
    cmd
}

/// `escadre` with both keys and the fake server.
fn both_keys(f: &Fleet, server: &FakeServer) -> assert_cmd::Command {
    let mut cmd = escadre(f, server);
    cmd.env("PROD_ANTHROPIC_API_KEY", PROD_KEY);
    cmd
}

/// `f`'s state, which holds no key; `ssh` never ran.
fn state(f: &Fleet) -> Value {
    SWEEP.assert_nothing_kept(f, false);
    serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap()
}

/// `value` with its object keys sorted at every depth, as Escadre sends request bodies.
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

/// The key `request` was sent with.
fn key_of(request: &HttpRequest) -> Option<&str> {
    request
        .headers
        .iter()
        .find(|(name, _)| name == "authorization")
        .and_then(|(_, value)| value.strip_prefix("Bearer "))
}

/// The calls the server got since `from`.
fn since(server: &FakeServer, from: usize) -> Vec<String> {
    server.calls()[from..].to_vec()
}

/// The calls the server got since `from`, each with the account its key reaches: `(default)`
/// or `(prod)`.
fn labeled(server: &FakeServer, from: usize) -> Vec<String> {
    server.requests()[from..]
        .iter()
        .map(|r| {
            let account = match key_of(r) {
                Some(KEY) => "(default)",
                Some(PROD_KEY) => "(prod)",
                _ => "(another key)",
            };
            format!("{} {account}", call_line(r))
        })
        .collect()
}

/// Every request the server got carries one of the keys in `authorization`, and no key
/// anywhere else: not in its path, its query, another header or its body.
fn assert_keys_only_in_authorization(server: &FakeServer) {
    for (line, request) in server.calls().into_iter().zip(server.requests()) {
        assert!(
            SWEEP
                .values
                .iter()
                .any(|(_, key)| key_of(&request) == Some(*key)),
            "{line} carries no key"
        );
        assert_no_canary(SWEEP.values, &format!("{line} target"), &line);
        let others = request
            .headers
            .iter()
            .filter(|(name, _)| name != "authorization");
        for (name, value) in request.query.iter().chain(others) {
            assert_no_canary(SWEEP.values, &format!("{line} {name}"), value);
        }
        assert_no_canary(
            SWEEP.values,
            &format!("{line} body"),
            &String::from_utf8_lossy(&request.body),
        );
    }
}

/// A relay on `127.0.0.1` in front of a fake server. As each request comes in, it notes the
/// request and whether `watched` exists at that moment: the file system and the account's log
/// together, so a test sees which side of a switch went first.
struct Witness {
    url: String,
    seen: Arc<Mutex<Vec<(String, bool)>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Witness {
    fn new(server: &FakeServer, watched: PathBuf) -> Witness {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let upstream = server.url().trim_start_matches("http://").to_string();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (seen, stop) = (seen.clone(), stop.clone());
            std::thread::spawn(move || {
                for client in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    relay(client.unwrap(), &upstream, &watched, &seen);
                }
            })
        };
        Witness {
            url,
            seen,
            stop,
            thread: Some(thread),
        }
    }

    /// Each request so far as `METHOD target`, with whether the watched path existed then.
    fn seen(&self) -> Vec<(String, bool)> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for Witness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept loop up so it sees `stop`.
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Notes `client`'s request with whether `watched` exists, then passes the request to
/// `upstream` and its answer back.
fn relay(client: TcpStream, upstream: &str, watched: &Path, seen: &Mutex<Vec<(String, bool)>>) {
    let mut request = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    request.read_line(&mut line).unwrap();
    let Some((target, _version)) = line.trim_end().rsplit_once(' ') else {
        return;
    };
    seen.lock()
        .unwrap()
        .push((target.to_string(), watched.exists()));
    let mut server = TcpStream::connect(upstream).unwrap();
    server.write_all(line.as_bytes()).unwrap();
    let mut to_server = server.try_clone().unwrap();
    std::thread::spawn(move || std::io::copy(&mut request, &mut to_server));
    std::io::copy(&mut server, &mut &client).unwrap();
    let _ = client.shutdown(Shutdown::Write);
}

const LISTING: [&str; 2] = [
    "GET /v1/agents?limit=100",
    "GET /v1/skills?source=custom&limit=100",
];

#[test]
fn applies_the_spec_example_end_to_end() {
    let f = managed(CONFIG);
    let server = serve(FakeAccount::new());
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["validate"]),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n".into(),
            WARNINGS.into()
        )
    );
    assert!(server.calls().is_empty(), "validate sends nothing");
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["plan"]),
        (Some(0), PLAN.into(), WARNINGS.into())
    );
    assert_eq!(server.calls(), LISTING, "plan sends GETs only");

    let applied = format!(
        "{PLAN}\n  ✓ researcher  claude-managed-agents  created\n      → agent_test0001 (version 1)\n\n  Done. 1 created.\n"
    );
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]),
        (Some(0), applied, WARNINGS.into())
    );
    assert_eq!(
        since(&server, 2),
        [LISTING[0], LISTING[1], "POST /v1/skills", "POST /v1/agents"]
    );
    let requests = server.requests();
    let skill = &requests[4];
    assert!(skill.headers.contains(&(
        "content-type".into(),
        "multipart/form-data; boundary=escadre-7171133cb720613d".into()
    )));
    assert_eq!(
        String::from_utf8(skill.body.clone()).unwrap(),
        format!(
            "--escadre-7171133cb720613d\r\nContent-Disposition: form-data; name=\"display_name\"\r\n\r\nescadre:researcher/cite-sources@sha256-7171133cb720613d\r\n--escadre-7171133cb720613d\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite-sources/SKILL.md\"\r\nContent-Type: application/octet-stream\r\n\r\n{SKILL_MD}\r\n--escadre-7171133cb720613d--\r\n"
        )
    );
    let mut created: Value = serde_json::from_str(DOCUMENT).unwrap();
    created["skills"] =
        json!([{ "skill_id": "skill_test0001", "type": "custom", "version": "skver_test0001" }]);
    created["metadata"] = json!({ "escadre_agent": "researcher" });
    created["name"] = json!("researcher");
    assert_eq!(
        requests[5].body,
        serde_json::to_vec(&sorted(&created)).unwrap()
    );
    SWEEP.assert_nothing_kept(&f, false);
    assert_eq!(
        f.project.read(".escadre/state.json"),
        format!(
            "{{\n  \"version\": 1,\n  \"agents\": {{\n    \"researcher\": {{\n      \"provider\": \"claude-managed-agents\",\n      \"rights\": {{\n        \"allow\": [\n          \"files.read\",\n          \"web.search\",\n          \"docs.search\"\n        ],\n        \"ask\": [\n          \"web.fetch\"\n        ],\n        \"deny\": [\n          \"shell\",\n          \"files.write\"\n        ]\n      }},\n      \"resources\": {{\n        \"api://ANTHROPIC_API_KEY/claude-managed-agents://agents/researcher\": {{\n          \"label\": \"agents/researcher\",\n          \"account\": \"ANTHROPIC_API_KEY\",\n          \"hash\": \"{}\"\n        }}\n      }}\n    }}\n  }}\n}}\n",
            hash_content(DOCUMENT)
        )
    );

    let before = server.calls().len();
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["plan"]),
        (Some(0), NO_CHANGES.into(), WARNINGS.into())
    );
    assert_eq!(since(&server, before), LISTING);
    let (code, stdout, stderr) = SWEEP.check(&mut keyless(&f, &server), &["plan"]);
    assert_eq!((code, stdout.as_str()), (Some(0), NO_CHANGES));
    assert_eq!(
        stderr,
        format!(
            "  ! researcher: ANTHROPIC_API_KEY isn't set, so plan skips the checks that need its value  escadre.yaml:10:5\n    → export it or add it to .env for a full plan; apply needs it\n{WARNINGS}"
        )
    );
    assert_eq!(
        server.calls().len(),
        before + 2,
        "without the key, plan sends nothing"
    );

    // Someone turns bash back on in the account.
    server.account().edit_agent("agent_test0001", |config| {
        config["tools"][0]["configs"]
            .as_array_mut()
            .unwrap()
            .retain(|c| c["name"] != "bash");
    });
    assert_eq!(server.account().agents()[0]["version"], 2);
    let drift = "\n  ~ researcher  agents/researcher  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n";
    let before = server.calls().len();
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["drift"]),
        (Some(2), drift.into(), WARNINGS.into())
    );
    assert_eq!(since(&server, before), LISTING, "drift sends GETs only");
    let update = "\n  ~ researcher  claude-managed-agents  update\n      ~ agents/researcher  (changed outside Escadre)\n\n  1 to update\n";
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["plan"]),
        (Some(0), update.into(), WARNINGS.into())
    );
    let before = server.calls().len();
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]),
        (
            Some(0),
            format!(
                "{update}\n  ✓ researcher  claude-managed-agents  updated\n      → agent_test0001 (version 3)\n\n  Done. 1 updated.\n"
            ),
            WARNINGS.into()
        )
    );
    assert_eq!(
        since(&server, before),
        [LISTING[0], LISTING[1], "POST /v1/agents/agent_test0001"]
    );
    let document: Value = serde_json::from_str(DOCUMENT).unwrap();
    assert_eq!(
        server.requests()[before + 2].body,
        serde_json::to_vec(&sorted(&json!({ "mcp_servers": document["mcp_servers"], "tools": document["tools"], "version": 2 }))).unwrap()
    );

    let before = server.calls().len();
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["destroy", "--yes"]),
        (
            Some(0),
            "\n  - researcher  claude-managed-agents  destroy\n\n  1 to destroy\n\n  ✓ researcher  claude-managed-agents  destroyed\n\n  Done. 1 destroyed.\n".into(),
            WARNINGS.into()
        )
    );
    assert_eq!(
        since(&server, before),
        [
            LISTING[0],
            LISTING[1],
            "POST /v1/agents/agent_test0001/archive",
            "DELETE /v1/skills/skill_test0001"
        ]
    );
    assert_eq!(server.account().agents()[0]["archived"], true);
    assert_eq!(server.account().skills(), Vec::<Value>::new());
    SWEEP.assert_nothing_kept(&f, false);
    assert_eq!(
        f.project.read(".escadre/state.json"),
        "{\n  \"version\": 1,\n  \"agents\": {}\n}\n"
    );
    // The key went to the fake server, in `authorization` only.
    assert!(server.requests().iter().all(|r| key_of(r) == Some(KEY)));
    assert_keys_only_in_authorization(&server);
}

#[test]
fn reports_the_note_in_json() {
    let f = managed(CONFIG);
    let server = serve(FakeAccount::new());
    let (code, stdout, _) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes", "--json"]);
    assert_eq!(code, Some(0));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["applied"],
        json!([{ "agent": "researcher", "provider": "claude-managed-agents", "action": "create", "note": "agent_test0001 (version 1)" }])
    );
    assert_eq!(
        document["changes"][0]["resources"],
        json!([{ "id": "api://ANTHROPIC_API_KEY/claude-managed-agents://agents/researcher", "account": "ANTHROPIC_API_KEY", "label": "agents/researcher", "action": "create" }])
    );
    server.account().edit_agent("agent_test0001", |c| {
        c.insert("system".into(), json!("Edited."));
    });
    let (code, stdout, _) = SWEEP.check(&mut escadre(&f, &server), &["drift", "--json"]);
    assert_eq!(code, Some(2));
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap()["drift"],
        json!([{ "agent": "researcher", "account": "ANTHROPIC_API_KEY", "label": "agents/researcher", "kind": "changed" }])
    );
    state(&f);
    assert_keys_only_in_authorization(&server);
}

#[test]
fn plans_and_checks_drift_without_the_key() {
    let f = managed(CONFIG);
    let server = serve(FakeAccount::new());
    assert_eq!(
        SWEEP
            .check(&mut escadre(&f, &server), &["apply", "--yes"])
            .0,
        Some(0)
    );
    let before = server.calls().len();
    std::fs::write(
        f.project.path("roles/researcher.md"),
        "You research questions.\n",
    )
    .unwrap();
    let unresolved = "  ! researcher: ANTHROPIC_API_KEY isn't set, so plan skips the checks that need its value  escadre.yaml:10:5\n    → export it or add it to .env for a full plan; apply needs it\n";
    assert_eq!(
        SWEEP.check(&mut keyless(&f, &server), &["plan"]),
        (
            Some(0),
            "\n  ~ researcher  claude-managed-agents  update\n      ~ agents/researcher  (not checked: ANTHROPIC_API_KEY isn't set)\n\n  1 to update\n".into(),
            format!("{unresolved}{WARNINGS}")
        )
    );
    assert_eq!(
        SWEEP.check(&mut keyless(&f, &server), &["drift"]),
        (
            Some(0),
            "\n  ? researcher  agents/researcher  not checked, ANTHROPIC_API_KEY isn't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n".into(),
            WARNINGS.into()
        )
    );
    let missing = "  ✕ researcher: ANTHROPIC_API_KEY isn't set  escadre.yaml:10:5\n    → export it, or add it to .env next to escadre.yaml\n";
    assert_eq!(
        SWEEP.check(&mut keyless(&f, &server), &["apply", "--yes"]),
        (Some(1), String::new(), format!("{missing}{WARNINGS}"))
    );
    assert_eq!(
        SWEEP.check(&mut keyless(&f, &server), &["destroy", "--yes"]),
        (Some(1), String::new(), format!("{WARNINGS}{missing}"))
    );
    assert_eq!(server.calls().len(), before, "nothing was sent");
    std::fs::write(f.project.path(".env"), format!("ANTHROPIC_API_KEY={KEY}\n")).unwrap();
    assert_eq!(
        SWEEP
            .check(&mut keyless(&f, &server), &["apply", "--yes"])
            .0,
        Some(0),
        "the key can come from .env"
    );
    assert_eq!(
        since(&server, before),
        [LISTING[0], LISTING[1], "POST /v1/agents/agent_test0001"]
    );
    state(&f);
    assert_keys_only_in_authorization(&server);
}

/// §9's agent on `prod` (`PROD_ANTHROPIC_API_KEY`) instead of the default account.
fn on_prod() -> String {
    CONFIG
        .replace(
            "agents:\n",
            "targets:\n  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\n\nagents:\n",
        )
        .replace(
            "    provider: claude-managed-agents\n",
            "    provider: claude-managed-agents\n    on: prod\n",
        )
}

/// §9's `plan` stderr for `on_prod()`, whose `targets` block and `on` line move `skills` and
/// `rights` five lines down.
fn on_prod_warnings() -> String {
    WARNINGS
        .replace("escadre.yaml:15:5", "escadre.yaml:20:5")
        .replace("escadre.yaml:13:5", "escadre.yaml:18:5")
}

#[test]
fn applies_on_a_target_with_its_own_key() {
    let f = managed(&on_prod());
    let server = serve_workspaces(vec![(PROD_KEY, Arc::new(FakeAccount::named("prod")))]);
    let mut cmd = keyless(&f, &server);
    cmd.env("PROD_ANTHROPIC_API_KEY", PROD_KEY);
    let plan = PLAN.replacen("create\n", "create  on prod\n", 1);
    assert_eq!(
        SWEEP.check(&mut cmd, &["apply", "--yes"]),
        (
            Some(0),
            format!(
                "{plan}\n  ✓ researcher  claude-managed-agents  created  on prod\n      → agent_prod0001 (version 1)\n\n  Done. 1 created.\n"
            ),
            on_prod_warnings()
        )
    );
    assert_eq!(
        server.calls(),
        [LISTING[0], LISTING[1], "POST /v1/skills", "POST /v1/agents"]
    );
    let state = state(&f);
    let agent = &state["agents"]["researcher"];
    assert_eq!(agent["target"], "prod");
    assert_eq!(
        agent["resources"]["api://PROD_ANTHROPIC_API_KEY/claude-managed-agents://agents/researcher"]
            ["account"],
        "PROD_ANTHROPIC_API_KEY"
    );
    // The default key reaches nothing here: it's never sent.
    assert_eq!(
        SWEEP.check(&mut both_keys(&f, &server), &["plan"]).1,
        NO_CHANGES
    );
    assert_eq!(since(&server, 4), LISTING);
    assert!(
        server
            .requests()
            .iter()
            .all(|r| key_of(r) == Some(PROD_KEY))
    );
    assert_keys_only_in_authorization(&server);
}

#[test]
fn moves_an_agent_between_accounts_creating_before_archiving() {
    let f = managed(CONFIG);
    let (default, prod) = (
        Arc::new(FakeAccount::new()),
        Arc::new(FakeAccount::named("prod")),
    );
    let server = serve_workspaces(vec![(KEY, default.clone()), (PROD_KEY, prod.clone())]);
    assert_eq!(
        SWEEP
            .check(&mut both_keys(&f, &server), &["apply", "--yes"])
            .0,
        Some(0)
    );
    f.configure(&on_prod());
    let before = server.calls().len();
    let (code, stdout, _) = SWEEP.check(&mut both_keys(&f, &server), &["apply", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(stdout.starts_with("\n  ~ researcher  claude-managed-agents  update  on prod\n      + agents/researcher\n      - agents/researcher\n"), "{stdout}");
    assert!(
        stdout.contains(
            "  ✓ researcher  claude-managed-agents  updated  on prod\n      → agent_prod0001 (version 1)\n"
        ),
        "{stdout}"
    );
    assert_eq!(
        labeled(&server, before),
        [
            "GET /v1/agents?limit=100 (default)",
            "GET /v1/skills?source=custom&limit=100 (default)",
            "GET /v1/agents?limit=100 (prod)",
            "GET /v1/skills?source=custom&limit=100 (prod)",
            "POST /v1/skills (prod)",
            "POST /v1/agents (prod)",
            "POST /v1/agents/agent_test0001/archive (default)",
            "DELETE /v1/skills/skill_test0001 (default)",
        ]
    );
    assert_eq!(default.agents()[0]["archived"], true);
    assert_eq!(prod.agents()[0]["archived"], false);
    let state = state(&f);
    assert_eq!(
        state["agents"]["researcher"]["resources"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["api://PROD_ANTHROPIC_API_KEY/claude-managed-agents://agents/researcher"]
    );
    assert_keys_only_in_authorization(&server);
}

#[test]
fn refuses_a_move_between_two_variables_of_one_workspace() {
    let f = managed(CONFIG);
    let shared = Arc::new(FakeAccount::new());
    let server = serve_workspaces(vec![(KEY, shared.clone()), (PROD_KEY, shared.clone())]);
    assert_eq!(
        SWEEP
            .check(&mut both_keys(&f, &server), &["apply", "--yes"])
            .0,
        Some(0)
    );
    f.configure(&on_prod());
    let before = server.calls().len();
    assert_eq!(
        SWEEP.check(&mut both_keys(&f, &server), &["apply", "--yes"]),
        (
            Some(1),
            String::new(),
            format!(
                "{}  ✕ researcher: ANTHROPIC_API_KEY and PROD_ANTHROPIC_API_KEY reach the same workspace (agent_test0001 is in both)\n    → use one variable for that workspace in escadre.yaml\n",
                on_prod_warnings()
            )
        ),
        "one error, not resource/unmanaged too"
    );
    assert_eq!(
        labeled(&server, before),
        [
            "GET /v1/agents?limit=100 (default)",
            "GET /v1/skills?source=custom&limit=100 (default)",
            "GET /v1/agents?limit=100 (prod)",
            "GET /v1/skills?source=custom&limit=100 (prod)",
        ],
        "both accounts listed, nothing else sent"
    );
    let state = state(&f);
    let agent = &state["agents"]["researcher"];
    assert!(agent.get("target").is_none(), "{agent}");
    assert_eq!(
        agent["resources"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["api://ANTHROPIC_API_KEY/claude-managed-agents://agents/researcher"]
    );
    assert_eq!(shared.agents().len(), 1);
    assert_keys_only_in_authorization(&server);
}

/// §9's agent on `claude-code` in `./ws`, without the tool, and the same agent on
/// `claude-managed-agents`, whose `workspace` only warns.
fn switch_configs() -> (String, String) {
    let code = CONFIG
        .replace(
            "provider: claude-managed-agents",
            "provider: claude-code\n    workspace: ./ws",
        )
        .replace("    tools: [docs]\n", "")
        .replace(
            "allow: [files.read, web.search, docs.search]",
            "allow: [files.read, web.search]",
        );
    let managed = code.replace("provider: claude-code", "provider: claude-managed-agents");
    (code, managed)
}

#[test]
fn switches_between_claude_code_and_claude_managed_agents_both_ways() {
    let (code, managed_config) = switch_configs();
    let f = managed(&code);
    let server = serve(FakeAccount::new());
    // Every request goes through the witness, which notes whether `CLAUDE.md` is there as each
    // one comes in: which side of the switch went first, not just which was printed first.
    let witness = Witness::new(&server, f.project.path("ws/CLAUDE.md"));
    let apply = || {
        let mut cmd = f.escadre();
        cmd.env("ANTHROPIC_API_KEY", KEY)
            .env("ESCADRE_ANTHROPIC_BASE_URL", &witness.url);
        SWEEP.check(&mut cmd, &["apply", "--yes"])
    };
    assert_eq!(apply().0, Some(0));
    assert!(f.project.path("ws/CLAUDE.md").is_file());
    assert!(server.calls().is_empty());

    f.configure(&managed_config);
    let (status, stdout, stderr) = apply();
    assert_eq!(status, Some(0), "{stderr}");
    assert!(
        stderr.contains("  ! researcher: claude-managed-agents runs agents in a cloud sandbox, so workspace isn't used"),
        "workspace only warns: {stderr}"
    );
    assert_eq!(
        witness.seen(),
        [
            (LISTING[0].to_string(), true),
            (LISTING[1].to_string(), true),
            ("POST /v1/skills".to_string(), true),
            ("POST /v1/agents".to_string(), true),
        ],
        "CLAUDE.md is still there when the agent is created"
    );
    assert!(!f.project.path("ws/CLAUDE.md").exists());
    let created = stdout
        .find(
            "  ✓ researcher  claude-managed-agents  created\n      → agent_test0001 (version 1)\n",
        )
        .unwrap();
    let destroyed = stdout
        .find("  ✓ researcher  claude-code            destroyed\n")
        .unwrap();
    assert!(
        created < destroyed,
        "printed: the new agent first: {stdout}"
    );
    assert!(
        stdout.contains("  - researcher  claude-code            destroy (after create)\n"),
        "{stdout}"
    );
    assert_eq!(server.account().agents().len(), 1);

    f.configure(&code);
    let (status, stdout, _) = apply();
    assert_eq!(status, Some(0));
    assert_eq!(
        witness.seen()[4..],
        [
            (LISTING[0].to_string(), true),
            (LISTING[1].to_string(), true),
            ("POST /v1/agents/agent_test0001/archive".to_string(), true),
            ("DELETE /v1/skills/skill_test0001".to_string(), true),
        ],
        "CLAUDE.md is written before the account is even listed, to archive the agent"
    );
    assert!(f.project.path("ws/CLAUDE.md").is_file());
    let written = stdout
        .find("  ✓ researcher  claude-code            created\n")
        .unwrap();
    let archived = stdout
        .find("  ✓ researcher  claude-managed-agents  destroyed\n")
        .unwrap();
    assert!(written < archived, "printed: the files first: {stdout}");
    assert!(
        stdout.contains("  - researcher  claude-managed-agents  destroy (after create)\n"),
        "{stdout}"
    );
    assert_eq!(server.account().agents()[0]["archived"], true);
    let state = state(&f);
    assert_eq!(state["agents"]["researcher"]["provider"], "claude-code");
    assert!(state["agents"]["researcher"].get("retiring").is_none());
    assert_eq!(
        witness
            .seen()
            .iter()
            .map(|(call, _)| call.clone())
            .collect::<Vec<_>>(),
        server.calls(),
        "the server got every request through the witness, as sent"
    );
    assert_keys_only_in_authorization(&server);
}

#[test]
fn leaves_what_isnt_escadres_alone() {
    let f = managed(CONFIG);
    let account = FakeAccount::new();
    // Someone else's agent with the same name and no tag, someone else's skill with the same
    // folder name, and another Escadre agent's skill with the same files.
    let theirs = account.create_agent(json!({ "name": "researcher", "model": "claude-opus-5-5" }));
    let files = [("cite-sources/SKILL.md", SKILL_MD)];
    let (their_skill, _) = account.upload_skill("cite-sources", &files);
    let (writers_skill, _) = account.upload_skill(
        "escadre:writer/cite-sources@sha256-7171133cb720613d",
        &files,
    );
    let foreign = [
        theirs.as_str(),
        their_skill.as_str(),
        writers_skill.as_str(),
    ];
    assert_eq!(
        foreign,
        ["agent_test0001", "skill_test0001", "skill_test0002"]
    );
    let server = serve(account);
    let untouched = |server: &FakeServer| {
        let agents = server.account().agents();
        let agent = agents.iter().find(|a| a["id"] == theirs).unwrap();
        assert_eq!(
            (&agent["archived"], &agent["version"], &agent["metadata"]),
            (&json!(false), &json!(1), &json!({})),
            "{agent}"
        );
        let skills: Vec<Value> = server
            .account()
            .skills()
            .iter()
            .map(|s| s["id"].clone())
            .collect();
        assert!(
            skills.contains(&json!(their_skill)) && skills.contains(&json!(writers_skill)),
            "{skills:?}"
        );
        for call in server.calls() {
            for id in foreign {
                assert!(!call.contains(id), "{call} names {id}");
            }
        }
    };

    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["plan"]),
        (Some(0), PLAN.into(), WARNINGS.into())
    );
    let (code, stdout, _) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]);
    assert_eq!(
        (code, stdout),
        (
            Some(0),
            format!(
                "{PLAN}\n  ✓ researcher  claude-managed-agents  created\n      → agent_test0002 (version 1)\n\n  Done. 1 created.\n"
            )
        )
    );
    untouched(&server);
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["plan"]).1,
        NO_CHANGES
    );
    assert_eq!(
        SWEEP.check(&mut escadre(&f, &server), &["drift"]).1,
        "\n  No drift. Everything matches the last apply.\n"
    );
    let before = server.calls().len();
    assert_eq!(
        SWEEP
            .check(&mut escadre(&f, &server), &["destroy", "--yes"])
            .0,
        Some(0)
    );
    assert_eq!(
        since(&server, before),
        [
            LISTING[0],
            LISTING[1],
            "POST /v1/agents/agent_test0002/archive",
            "DELETE /v1/skills/skill_test0003"
        ]
    );
    untouched(&server);
    assert_eq!(
        server
            .account()
            .skills()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        [their_skill.as_str(), writers_skill.as_str()],
        "only the skills that aren't researcher's are left"
    );
    state(&f);
    assert_keys_only_in_authorization(&server);
}

#[test]
fn sends_another_checkout_to_the_state_that_manages_the_agent() {
    let server = serve(FakeAccount::new());
    let first = managed(CONFIG);
    assert_eq!(
        SWEEP
            .check(&mut escadre(&first, &server), &["apply", "--yes"])
            .0,
        Some(0)
    );
    // Another checkout of the same project, or a CI job: same config, no state.
    let second = managed(CONFIG);
    let before = server.calls().len();
    let unmanaged = format!(
        "{WARNINGS}  ✕ researcher: agents/researcher already exists and isn't managed by Escadre\n    → if no other Escadre state manages it, run escadre import researcher --provider claude-managed-agents to adopt it (add --on <target> if it runs on one); otherwise apply from that state, or share it\n"
    );
    assert_eq!(
        SWEEP.check(&mut escadre(&second, &server), &["plan"]),
        (Some(1), String::new(), unmanaged.clone())
    );
    assert_eq!(
        SWEEP.check(&mut escadre(&second, &server), &["apply", "--yes"]),
        (Some(1), String::new(), unmanaged)
    );
    assert_eq!(
        since(&server, before),
        [LISTING, LISTING].concat(),
        "GETs only"
    );
    // Without the key, plan can't see the account, so the agent reads as new.
    let unresolved = "  ! researcher: ANTHROPIC_API_KEY isn't set, so plan skips the checks that need its value  escadre.yaml:10:5\n    → export it or add it to .env for a full plan; apply needs it\n";
    assert_eq!(
        SWEEP.check(&mut keyless(&second, &server), &["plan"]),
        (Some(0), PLAN.into(), format!("{unresolved}{WARNINGS}"))
    );
    assert_eq!(server.calls().len(), before + 4, "nothing sent");
    assert!(!second.project.path(".escadre/state.json").exists());
    let agents = server.account().agents();
    assert_eq!(
        (agents.len(), &agents[0]["archived"], &agents[0]["version"]),
        (1, &json!(false), &json!(1)),
        "the first checkout's agent is untouched"
    );
    assert_eq!(
        SWEEP.check(&mut escadre(&first, &server), &["plan"]),
        (Some(0), NO_CHANGES.into(), WARNINGS.into())
    );
    assert_keys_only_in_authorization(&server);
}

/// The ids of the custom skills the account holds.
fn skill_ids(server: &FakeServer) -> Vec<String> {
    server
        .account()
        .skills()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

/// The reference to §9's skill as its first upload, `skill_test0001`.
fn first_skill() -> Value {
    json!([{ "skill_id": "skill_test0001", "type": "custom", "version": "skver_test0001" }])
}

#[test]
fn keeps_the_skills_of_an_agent_you_untagged() {
    // §9's agent applied, then untagged in the account: it's yours now, and it still uses
    // `skill_test0001`.
    let untagged = || {
        let f = managed(CONFIG);
        let server = serve(FakeAccount::new());
        assert_eq!(
            SWEEP
                .check(&mut escadre(&f, &server), &["apply", "--yes"])
                .0,
            Some(0)
        );
        server.account().edit_agent("agent_test0001", |c| {
            c.insert("metadata".into(), json!({}));
        });
        (f, server)
    };
    let yours = |server: &FakeServer| {
        let agents = server.account().agents();
        let agent = agents.iter().find(|a| a["id"] == "agent_test0001").unwrap();
        assert_eq!(
            (&agent["archived"], &agent["skills"]),
            (&json!(false), &first_skill()),
            "{agent}"
        );
        assert!(
            skill_ids(server).contains(&"skill_test0001".to_string()),
            "the skill it uses is still there"
        );
    };

    // `apply` creates another agent with the tag, and leaves the skill yours uses.
    let (f, server) = untagged();
    let before = server.calls().len();
    let (code, stdout, _) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("(deleted outside Escadre)"), "{stdout}");
    assert_eq!(
        since(&server, before),
        [LISTING[0], LISTING[1], "POST /v1/skills", "POST /v1/agents"]
    );
    yours(&server);
    let before = server.calls().len();
    assert_eq!(
        SWEEP
            .check(&mut escadre(&f, &server), &["destroy", "--yes"])
            .0,
        Some(0)
    );
    assert_eq!(
        since(&server, before),
        [
            LISTING[0],
            LISTING[1],
            "POST /v1/agents/agent_test0002/archive",
            "DELETE /v1/skills/skill_test0002"
        ]
    );
    yours(&server);
    assert_eq!(skill_ids(&server), ["skill_test0001"]);
    state(&f);
    assert_keys_only_in_authorization(&server);

    // `destroy` right after untagging has nothing to archive, and leaves the skill too.
    let (f, server) = untagged();
    let before = server.calls().len();
    assert_eq!(
        SWEEP
            .check(&mut escadre(&f, &server), &["destroy", "--yes"])
            .0,
        Some(0)
    );
    assert_eq!(since(&server, before), LISTING);
    yours(&server);
    state(&f);
    assert_keys_only_in_authorization(&server);
}

#[test]
fn keeps_a_skill_another_agent_uses() {
    // Your own agent, or one another Escadre state manages, pointed at researcher's skill by
    // hand.
    for (name, metadata) in [
        ("mine", json!({})),
        ("writer", json!({ "escadre_agent": "writer" })),
    ] {
        let f = managed(CONFIG);
        let server = serve(FakeAccount::new());
        assert_eq!(
            SWEEP
                .check(&mut escadre(&f, &server), &["apply", "--yes"])
                .0,
            Some(0)
        );
        let other = server.account().create_agent(json!({
            "name": name,
            "model": "claude-opus-5-5",
            "metadata": metadata,
            "skills": first_skill(),
        }));
        assert_eq!(other, "agent_test0002");
        let untouched = |server: &FakeServer| {
            let agents = server.account().agents();
            let agent = agents.iter().find(|a| a["id"] == other).unwrap();
            assert_eq!(
                (&agent["archived"], &agent["version"], &agent["skills"]),
                (&json!(false), &json!(1), &first_skill()),
                "{name}: {agent}"
            );
            assert!(
                skill_ids(server).contains(&"skill_test0001".to_string()),
                "{name}: the skill it uses is still there"
            );
        };

        // A changed skill replaces researcher's, and the old one stays while the other agent
        // uses it.
        std::fs::write(
            f.project.path("skills/cite-sources/SKILL.md"),
            SKILL_MD.replace("every claim", "each claim"),
        )
        .unwrap();
        let before = server.calls().len();
        assert_eq!(
            SWEEP
                .check(&mut escadre(&f, &server), &["apply", "--yes"])
                .0,
            Some(0),
            "{name}"
        );
        assert_eq!(
            since(&server, before),
            [
                LISTING[0],
                LISTING[1],
                "POST /v1/skills",
                "POST /v1/agents/agent_test0001"
            ],
            "{name}"
        );
        untouched(&server);
        let before = server.calls().len();
        assert_eq!(
            SWEEP
                .check(&mut escadre(&f, &server), &["destroy", "--yes"])
                .0,
            Some(0),
            "{name}"
        );
        assert_eq!(
            since(&server, before),
            [
                LISTING[0],
                LISTING[1],
                "POST /v1/agents/agent_test0001/archive",
                "DELETE /v1/skills/skill_test0002"
            ],
            "{name}"
        );
        untouched(&server);
        assert_eq!(skill_ids(&server), ["skill_test0001"], "{name}");
        state(&f);
        assert_keys_only_in_authorization(&server);
    }
}

/// The provider of `f`'s agent, and the provider of its `retiring` record (`None` without one).
fn records(f: &Fleet) -> (String, Option<String>) {
    let state = state(f);
    let agent = &state["agents"]["researcher"];
    (
        agent["provider"].as_str().unwrap().into(),
        agent["retiring"]["provider"].as_str().map(str::to_string),
    )
}

#[test]
fn keeps_the_old_agent_until_a_failed_switch_resumes() {
    let (code, managed_config) = switch_configs();
    let f = managed(&code);
    let server = serve(FakeAccount::new());
    assert_eq!(
        SWEEP
            .check(&mut escadre(&f, &server), &["apply", "--yes"])
            .0,
        Some(0)
    );

    // To claude-managed-agents: the agent is created, then the old files can't go.
    f.configure(&managed_config);
    let ws = f.project.path("ws");
    let lock = |mode| {
        std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    lock(0o500);
    let (status, stdout, stderr) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]);
    lock(0o700);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(
        stdout.contains(
            "  ✓ researcher  claude-managed-agents  created\n      → agent_test0001 (version 1)\n"
        ),
        "{stdout}"
    );
    assert!(!stdout.contains("destroyed"), "{stdout}");
    let failure = stderr.lines().last().unwrap();
    assert!(
        failure.starts_with("  ✕ researcher: can't remove ")
            && failure.ends_with("/ws/CLAUDE.md: Permission denied (os error 13)"),
        "{stderr}"
    );
    assert!(f.project.path("ws/CLAUDE.md").is_file());
    assert_eq!(
        records(&f),
        ("claude-managed-agents".into(), Some("claude-code".into()))
    );
    let before = server.calls().len();
    let (status, stdout, _) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]);
    assert_eq!(status, Some(0));
    assert_eq!(
        stdout,
        "\n  - researcher  claude-code  destroy (after create)\n\n  1 to destroy\n\n  ✓ researcher  claude-code  destroyed\n\n  Done. 1 destroyed.\n"
    );
    assert_eq!(
        since(&server, before),
        LISTING,
        "the agent isn't created twice"
    );
    assert!(!f.project.path("ws/CLAUDE.md").exists());
    assert_eq!(records(&f), ("claude-managed-agents".into(), None));

    // Back to claude-code: the files are written, then the archive fails with an error that
    // echoes the key, which shows masked.
    f.configure(&code);
    server.account().fail(
        Method::Post,
        "/v1/agents/agent_test0001/archive",
        500,
        "the archive failed for {key}",
    );
    let (status, stdout, stderr) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(
        stdout.contains("  ✓ researcher  claude-code            created\n"),
        "{stdout}"
    );
    assert!(!stdout.contains("destroyed"), "{stdout}");
    assert!(
        stderr.ends_with("  ✕ researcher: the Claude API answered 500 api_error: the archive failed for ${ANTHROPIC_API_KEY} (request req_test500)\n"),
        "{stderr}"
    );
    assert!(f.project.path("ws/CLAUDE.md").is_file());
    assert_eq!(server.account().agents()[0]["archived"], false);
    assert_eq!(server.account().skills().len(), 1, "the skill stays");
    assert_eq!(
        records(&f),
        ("claude-code".into(), Some("claude-managed-agents".into()))
    );
    let before = server.calls().len();
    let (status, stdout, _) = SWEEP.check(&mut escadre(&f, &server), &["apply", "--yes"]);
    assert_eq!(status, Some(0));
    assert_eq!(
        stdout,
        "\n  - researcher  claude-managed-agents  destroy (after create)\n\n  1 to destroy\n\n  ✓ researcher  claude-managed-agents  destroyed\n\n  Done. 1 destroyed.\n"
    );
    assert_eq!(
        since(&server, before),
        [
            LISTING[0],
            LISTING[1],
            "POST /v1/agents/agent_test0001/archive",
            "DELETE /v1/skills/skill_test0001"
        ]
    );
    assert_eq!(server.account().agents()[0]["archived"], true);
    assert_eq!(records(&f), ("claude-code".into(), None));
    assert_keys_only_in_authorization(&server);
}

#[test]
fn reports_placement_errors_through_the_cli() {
    let validate = |config: &str| {
        let f = managed(config);
        SWEEP.check(&mut f.escadre(), &["validate"])
    };
    let base = "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./roles/researcher.md\n";
    assert_eq!(
        validate(&format!("targets:\n  ci:\n    hosts: [ci-1.internal]\n{base}    on: ci\n")),
        (Some(1), String::new(), "  ✕ researcher: researcher uses claude-managed-agents, which runs in a provider account, but target ci lists hosts  escadre.yaml:9:5\n    → point on at a target with an api_key, or remove on to use ANTHROPIC_API_KEY\n".into())
    );
    assert_eq!(
        validate(&format!("{base}    on: local\n")),
        (Some(1), String::new(), "  ✕ researcher: researcher uses claude-managed-agents, which doesn't run on a machine  escadre.yaml:6:5\n    → remove on: local\n".into())
    );
    assert_eq!(
        validate("targets:\n  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\nagents:\n  reviewer:\n    provider: claude-code\n    on: prod\n    workspace: ./ws\n    role: ./reviewer.md\n"),
        (Some(1), String::new(), "  ✕ reviewer: reviewer uses claude-code, which runs on a machine, but target prod is a provider account  escadre.yaml:7:5\n    → point on at a target with hosts, or remove on\n".into())
    );
    assert_eq!(
        validate(&format!("targets:\n  prod:\n    api_key: sk-ant-live\n{base}")),
        (Some(1), String::new(), "  ✕ targets.prod.api_key should be a variable, so the key stays out of your repo  escadre.yaml:3:5\n    → use api_key: ${PROD_ANTHROPIC_API_KEY} and set its value in your environment or .env\n".into())
    );
    assert_eq!(
        validate(&format!("targets:\n  prod:\n    hosts: [a]\n    api_key: ${{K}}\n{base}")),
        (Some(1), String::new(), "  ✕ target \"prod\" can't have both hosts and an api_key  escadre.yaml:2:3\n    → use hosts for machines, or api_key for a provider account\n".into())
    );
    assert_eq!(
        validate(&format!("targets:\n  prod:\n    user: deploy\n{base}")),
        (Some(1), String::new(), "  ✕ target \"prod\" needs hosts or an api_key  escadre.yaml:2:3\n    → add hosts for machines over SSH, or api_key: ${VAR} for a provider account\n".into())
    );
    assert_eq!(
        validate(&format!("{base}    listens: [help]\nchannels:\n  help:\n    type: telegram\n    token: ${{HELP_BOT_TOKEN}}\n    users: [123456789]\n")),
        (Some(1), String::new(), "  ✕ researcher: claude-managed-agents agents can't listen to channels  escadre.yaml:6:5\n    → remove listens, or move researcher to a provider with channels: openclaw, hermes\n".into())
    );
}

#[test]
fn refuses_base_urls_that_could_leave_this_machine() {
    let f = managed(
        "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./roles/researcher.md\n",
    );
    for url in [
        "http://example.com",
        "http://localhost:4010",
        "https://user@host",
    ] {
        let mut cmd = f.escadre();
        cmd.env("ANTHROPIC_API_KEY", KEY)
            .env("ESCADRE_ANTHROPIC_BASE_URL", url);
        assert_eq!(
            SWEEP.check(&mut cmd, &["plan"]),
            (
                Some(1),
                String::new(),
                "  ✕ researcher: ESCADRE_ANTHROPIC_BASE_URL should be an https:// URL, or http:// on 127.0.0.1 or [::1], without a user, query or fragment\n    → fix it, or unset it\n".into()
            ),
            "{url}"
        );
    }
    // The harness's closed port: a test that forgets its server fails here.
    let mut closed = f.escadre();
    closed.env("ANTHROPIC_API_KEY", KEY);
    let (code, stdout, stderr) = SWEEP.check(&mut closed, &["plan"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("  ✕ researcher: can't reach http://127.0.0.1:9: "),
        "{stderr}"
    );
    assert!(
        stderr.ends_with(
            "    → check your network connection, and ESCADRE_ANTHROPIC_BASE_URL if you set it\n"
        ),
        "{stderr}"
    );
}
