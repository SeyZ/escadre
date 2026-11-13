//! The fake account and server behave as the verified sources say the API does (M6 spec §10).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use escadre_claude_managed_agents::testing::{FakeAccount, call_line, serve, serve_workspaces};
use escadre_provider::http::{HttpRequest, HttpTransport, Method};
use serde_json::{Value, json};

fn request(method: Method, path: &str, query: &[(&str, &str)], body: Option<Value>) -> HttpRequest {
    let mut headers = vec![
        ("anthropic-version".to_string(), "2026-10-21".to_string()),
        ("accept".to_string(), "application/json".to_string()),
    ];
    if path.starts_with("/v1/agents") {
        headers.push(("anthropic-beta".into(), "managed-agents-2026-04-01".into()));
    }
    if body.is_some() {
        headers.push(("content-type".into(), "application/json".into()));
    }
    HttpRequest {
        method,
        path: path.into(),
        query: query
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        headers,
        body: body
            .map(|b| serde_json::to_vec(&b).unwrap())
            .unwrap_or_default(),
    }
}

fn send(account: &FakeAccount, request: &HttpRequest) -> (u16, Value) {
    let response = account.send(request).unwrap();
    (
        response.status,
        serde_json::from_slice(&response.body).unwrap(),
    )
}

fn agent(name: &str) -> Value {
    json!({ "name": name, "model": "claude-opus-5-5", "metadata": { "escadre_agent": name } })
}

/// Asserts that `response` is the API's `400` with `message`.
fn assert_refused(response: (u16, Value), message: &str) {
    assert_eq!(
        response,
        (
            400,
            json!({ "type": "error", "error": { "type": "invalid_request_error", "message": message }, "request_id": "req_test400" })
        ),
        "{message}"
    );
}

fn ids(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn pages_at_the_requested_limit_with_cursors_tied_to_the_query() {
    let account = FakeAccount::new();
    for i in 0..250 {
        account.create_agent(agent(&format!("a{i}")));
    }
    let list =
        |query: &[(&str, &str)]| send(&account, &request(Method::Get, "/v1/agents", query, None));
    let (status, first) = list(&[("limit", "100")]);
    assert_eq!((status, ids(&first).len()), (200, 100));
    assert_eq!(ids(&first)[0], "agent_test0001");
    assert_eq!(first["next_page"], "100|limit=100");
    let (_, second) = list(&[("limit", "100"), ("page", "100|limit=100")]);
    assert_eq!(ids(&second)[0], "agent_test0101");
    assert_eq!(second["next_page"], "200|limit=100");
    let (_, third) = list(&[("limit", "100"), ("page", "200|limit=100")]);
    assert_eq!(
        (ids(&third).len(), third["next_page"].clone()),
        (50, Value::Null)
    );
    assert_refused(
        list(&[("limit", "50"), ("page", "100|limit=100")]),
        "this page cursor belongs to another query",
    );
    let (_, default) = list(&[]);
    assert_eq!(ids(&default).len(), 20);
    for limit in ["101", "0", "ten"] {
        assert_refused(list(&[("limit", limit)]), "limit: must be from 1 to 100");
    }
    for cursor in [
        "251|limit=100",
        "18446744073709551615|limit=100",
        "x|limit=100",
    ] {
        assert_refused(
            list(&[("limit", "100"), ("page", cursor)]),
            "invalid page cursor",
        );
    }
}

#[test]
fn hides_archived_agents_and_refuses_to_update_them() {
    let account = FakeAccount::new();
    let id = account.create_agent(agent("researcher"));
    let other = account.create_agent(agent("writer"));
    account.archive_agent(&id);
    let (_, live) = send(
        &account,
        &request(Method::Get, "/v1/agents", &[("limit", "100")], None),
    );
    assert_eq!(ids(&live), std::slice::from_ref(&other));
    let (_, all) = send(
        &account,
        &request(
            Method::Get,
            "/v1/agents",
            &[("include_archived", "true")],
            None,
        ),
    );
    assert_eq!(ids(&all), [id.clone(), other.clone()]);
    assert_refused(
        send(
            &account,
            &request(
                Method::Post,
                &format!("/v1/agents/{id}"),
                &[],
                Some(json!({ "system": "x" })),
            ),
        ),
        "archived agents are read-only",
    );
    let (status, archived) = send(
        &account,
        &request(
            Method::Post,
            &format!("/v1/agents/{other}/archive"),
            &[],
            None,
        ),
    );
    assert_eq!((status, archived["archived_at"].is_string()), (200, true));
}

#[test]
fn versions_every_change_and_refuses_a_stale_version() {
    let account = FakeAccount::new();
    let (status, created) = send(
        &account,
        &request(
            Method::Post,
            "/v1/agents",
            &[],
            Some(
                json!({ "name": "researcher", "model": "claude-opus-5-5", "system": "Research.", "metadata": { "escadre_agent": "researcher", "team": "docs" } }),
            ),
        ),
    );
    assert_eq!(
        (status, created["version"].clone(), created["id"].clone()),
        (200, json!(1), json!("agent_test0001"))
    );
    assert_eq!(
        created["model"],
        json!({ "id": "claude-opus-5-5", "speed": "standard" })
    );
    assert_eq!(
        created["execution_identity"],
        json!({ "type": "service_account" })
    );
    let update = |body: Value| {
        send(
            &account,
            &request(Method::Post, "/v1/agents/agent_test0001", &[], Some(body)),
        )
    };
    let (_, same) = update(json!({ "system": "Research.", "version": 1 }));
    assert_eq!(
        same["version"], 1,
        "an update that changes nothing makes no version"
    );
    let (_, changed) = update(
        json!({ "system": "Research more.", "version": 1, "metadata": { "team": null, "owner": "me" } }),
    );
    assert_eq!(changed["version"], 2);
    assert_eq!(
        changed["metadata"],
        json!({ "escadre_agent": "researcher", "owner": "me" })
    );
    let (status, conflict) = update(json!({ "system": "x", "version": 1 }));
    assert_eq!(status, 409);
    assert_eq!(
        conflict,
        json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "the agent's version is not the one given" }, "request_id": "req_test409" })
    );
    assert_refused(
        update(
            json!({ "mcp_servers": [{ "name": "docs", "type": "url", "url": "https://mcp.example.com/mcp" }] }),
        ),
        "mcp_servers: docs isn't referenced by an mcp_toolset",
    );
    let (_, replaced) = update(json!({
        "mcp_servers": [{ "name": "docs", "type": "url", "url": "https://mcp.example.com/mcp" }],
        "tools": [{ "type": "mcp_toolset", "mcp_server_name": "docs" }],
        "multiagent": null,
        "execution_identity": null,
    }));
    assert_eq!(replaced["version"], 3);
    assert_eq!(
        replaced["tools"],
        json!([{ "type": "mcp_toolset", "mcp_server_name": "docs" }])
    );
    let (_, cleared) = update(json!({ "tools": [], "mcp_servers": [] }));
    assert_eq!(
        (cleared["version"].clone(), cleared["tools"].clone()),
        (json!(4), json!([]))
    );
    assert_refused(update(json!({ "model": null })), "model: can't be cleared");
}

const BODY: &str = "--b1\r\nContent-Disposition: form-data; name=\"display_name\"\r\n\r\nescadre:researcher/cite@sha256-1\r\n--b1\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite/SKILL.md\"\r\nContent-Type: application/octet-stream\r\n\r\n---\nname: cite\ndescription: Cite sources.\n---\r\n--b1\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite/notes/a.md\"\r\nContent-Type: application/octet-stream\r\n\r\nA\r\n--b1--\r\n";

fn upload(account: &FakeAccount, body: &str) -> (u16, Value) {
    let mut req = request(Method::Post, "/v1/skills", &[], None);
    req.headers.push((
        "content-type".into(),
        "multipart/form-data; boundary=b1".into(),
    ));
    req.body = body.as_bytes().to_vec();
    send(account, &req)
}

#[test]
fn keeps_skills_with_their_versions_and_deletes_them_whole() {
    let account = FakeAccount::new();
    let (status, skill) = upload(&account, BODY);
    assert_eq!(
        (status, skill),
        (
            200,
            json!({ "id": "skill_test0001", "type": "skill", "display_name": "escadre:researcher/cite@sha256-1", "latest_version_id": "skver_test0001", "source": { "type": "custom" }, "created_at": "2026-11-10T09:00:00Z", "updated_at": "2026-11-10T09:00:00Z" })
        )
    );
    assert_eq!(
        account.skill_files("skill_test0001"),
        [
            (
                "cite/SKILL.md".to_string(),
                "---\nname: cite\ndescription: Cite sources.\n---".to_string()
            ),
            ("cite/notes/a.md".to_string(), "A".to_string())
        ]
    );
    assert_refused(
        upload(&account, &BODY.replace("cite/notes", "other/notes")),
        "a skill is one directory holding SKILL.md",
    );
    let newer = account.add_skill_version("skill_test0001");
    let (_, list) = send(
        &account,
        &request(
            Method::Get,
            "/v1/skills",
            &[("source", "custom"), ("limit", "100")],
            None,
        ),
    );
    assert_eq!(list["data"][0]["latest_version_id"], newer);
    let (status, one) = send(
        &account,
        &request(Method::Get, "/v1/skills/skill_test0001", &[], None),
    );
    assert_eq!((status, one), (200, list["data"][0].clone()));
    let refer = |version: &str| json!({ "name": "r", "model": "claude-opus-5-5", "skills": [{ "type": "custom", "skill_id": "skill_test0001", "version": version }] });
    assert_eq!(
        send(
            &account,
            &request(
                Method::Post,
                "/v1/agents",
                &[],
                Some(refer("skver_test0001"))
            )
        )
        .0,
        200
    );
    assert_refused(
        send(
            &account,
            &request(Method::Post, "/v1/agents", &[], Some(refer("skver_nope"))),
        ),
        "skills: version not found",
    );
    let (status, deleted) = send(
        &account,
        &request(Method::Delete, "/v1/skills/skill_test0001", &[], None),
    );
    assert_eq!(
        (status, deleted),
        (
            200,
            json!({ "id": "skill_test0001", "type": "skill_deleted" })
        )
    );
    assert!(account.skills().is_empty());
    assert_eq!(
        send(
            &account,
            &request(Method::Delete, "/v1/skills/skill_test0001", &[], None)
        )
        .0,
        404
    );
}

#[test]
fn refuses_requests_without_the_spec_headers() {
    let account = FakeAccount::new();
    let message = |req: HttpRequest| {
        send(&account, &req).1["error"]["message"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut no_version = request(Method::Get, "/v1/agents", &[], None);
    no_version.headers.remove(0);
    assert_eq!(
        message(no_version),
        "anthropic-version: 2026-10-21 is required"
    );
    let mut no_beta = request(Method::Get, "/v1/agents", &[], None);
    no_beta.headers.pop();
    assert_eq!(
        message(no_beta),
        "anthropic-beta: managed-agents-2026-04-01 is required"
    );
    let mut beta_on_skills = request(Method::Get, "/v1/skills", &[], None);
    beta_on_skills
        .headers
        .push(("anthropic-beta".into(), "managed-agents-2026-04-01".into()));
    assert_eq!(
        message(beta_on_skills),
        "the Skills API takes no anthropic-beta"
    );
    let mut no_type = request(Method::Post, "/v1/agents", &[], Some(agent("a")));
    no_type.headers.pop();
    assert_eq!(
        message(no_type),
        "the body's content-type is wrong or missing"
    );
    let mut accept = request(Method::Get, "/v1/skills", &[], None);
    accept.headers[1].1 = "*/*".into();
    assert_eq!(message(accept), "accept: application/json is required");
    let mut twice = request(Method::Post, "/v1/agents", &[], Some(agent("a")));
    twice
        .headers
        .push(("content-type".into(), "text/plain".into()));
    assert_eq!(message(twice), "duplicate header content-type");
    let id = account.create_agent(agent("a"));
    for (method, path) in [
        (Method::Get, "/v1/agents".to_string()),
        (Method::Post, format!("/v1/agents/{id}/archive")),
        (Method::Delete, "/v1/skills/skill_test0001".to_string()),
    ] {
        let with_body = request(method, &path, &[], Some(json!({})));
        assert_eq!(message(with_body), "this request takes no body", "{path}");
    }
    assert_eq!(account.agents()[0]["archived"], false);
    assert_eq!(account.requests().len(), 9, "every request is recorded");
}

#[test]
fn answers_in_the_resolved_shape_when_asked() {
    let account = FakeAccount::new().resolved();
    let (_, skill) = upload(&account, BODY);
    let config = json!({
        "name": "r",
        "model": "claude-opus-5-5",
        "tools": [
            { "type": "agent_toolset_20260401", "configs": [{ "name": "bash", "enabled": false }, { "name": "web_fetch", "permission_policy": { "type": "always_ask" } }] },
            { "type": "mcp_toolset", "mcp_server_name": "docs", "configs": [{ "name": "search", "permission_policy": { "type": "always_allow" } }] }
        ],
        "mcp_servers": [{ "name": "docs", "type": "url", "url": "https://mcp.example.com/mcp" }],
        "skills": [{ "type": "custom", "skill_id": skill["id"] }],
    });
    let (_, created) = send(
        &account,
        &request(Method::Post, "/v1/agents", &[], Some(config)),
    );
    let toolset = &created["tools"][0];
    assert_eq!(
        toolset["default_config"],
        json!({ "enabled": true, "permission_policy": { "type": "always_allow" } })
    );
    assert_eq!(toolset["configs"].as_array().unwrap().len(), 8);
    assert_eq!(
        toolset["configs"][0],
        json!({ "enabled": false, "name": "bash", "permission_policy": { "type": "always_allow" }, "type": "bash" })
    );
    assert_eq!(
        toolset["configs"][6],
        json!({ "enabled": true, "name": "web_fetch", "permission_policy": { "type": "always_ask" }, "type": "web_fetch", "url_sources": null })
    );
    assert_eq!(
        created["tools"][1],
        json!({ "type": "mcp_toolset", "mcp_server_name": "docs", "configs": [{ "enabled": true, "name": "search", "permission_policy": { "type": "always_allow" } }], "default_config": { "enabled": true, "permission_policy": { "type": "always_ask" } } })
    );
    assert_eq!(
        created["skills"][0]["version"], "skver_test0001",
        "resolved to the latest"
    );
}

#[test]
fn echoes_pinned_versions_and_urls_as_its_switches_say() {
    let config = json!({
        "name": "r",
        "model": "claude-opus-5-5",
        "tools": [{ "type": "mcp_toolset", "mcp_server_name": "docs" }],
        "mcp_servers": [{ "name": "docs", "type": "url", "url": "HTTPS://MCP.Example.com:443/mcp/" }],
    });
    let account = FakeAccount::new().normalizing_urls();
    let (_, created) = send(
        &account,
        &request(Method::Post, "/v1/agents", &[], Some(config.clone())),
    );
    assert_eq!(
        created["mcp_servers"][0]["url"],
        "https://mcp.example.com/mcp"
    );
    let account = FakeAccount::new();
    let (_, created) = send(
        &account,
        &request(Method::Post, "/v1/agents", &[], Some(config)),
    );
    assert_eq!(
        created["mcp_servers"][0]["url"],
        "HTTPS://MCP.Example.com:443/mcp/"
    );
    let pinned = |account: &FakeAccount| {
        let (_, skill) = upload(account, BODY);
        let config = json!({ "name": "r", "model": "m", "skills": [{ "type": "custom", "skill_id": skill["id"], "version": skill["latest_version_id"] }] });
        send(
            account,
            &request(Method::Post, "/v1/agents", &[], Some(config)),
        )
        .1["skills"]
            .clone()
    };
    assert_eq!(
        pinned(&FakeAccount::new()),
        json!([{ "type": "custom", "skill_id": "skill_test0001", "version": "skver_test0001" }])
    );
    assert_eq!(
        pinned(&FakeAccount::new().without_pinned_versions()),
        json!([{ "type": "custom", "skill_id": "skill_test0001" }])
    );
}

#[test]
fn fails_the_requests_a_test_asks_for() {
    let account = FakeAccount::new();
    account.fail(Method::Get, "/v1/agents", 401, "invalid key {key}");
    account.fail_retry(Method::Get, "/v1/skills", 429, "3");
    let mut list = request(Method::Get, "/v1/agents", &[], None);
    list.headers
        .push(("authorization".into(), "Bearer sk-ant-canary-5e1b7c".into()));
    let (status, body) = send(&account, &list);
    assert_eq!(
        (status, body["error"]["message"].clone()),
        (401, json!("invalid key sk-ant-canary-5e1b7c"))
    );
    assert_eq!(body["error"]["type"], "authentication_error");
    assert_eq!(send(&account, &list).0, 200, "once only");
    let printed = format!("{:?} {}", account.requests(), account.calls().join(" "));
    assert!(
        !printed.contains("canary"),
        "printing a recorded request never shows the key"
    );
    let response = account
        .send(&request(Method::Get, "/v1/skills", &[], None))
        .unwrap();
    assert_eq!(
        (response.status, response.header("retry-after")),
        (429, Some("3"))
    );
}

#[test]
fn repeats_the_cursor_when_stuck() {
    let account = FakeAccount::new().stuck_paging();
    account.create_agent(agent("a"));
    let (_, first) = send(
        &account,
        &request(Method::Get, "/v1/agents", &[("limit", "100")], None),
    );
    let cursor = first["next_page"].as_str().unwrap().to_string();
    let (_, again) = send(
        &account,
        &request(
            Method::Get,
            "/v1/agents",
            &[("limit", "100"), ("page", &cursor)],
            None,
        ),
    );
    assert_eq!(again["next_page"], cursor.as_str());
}

/// The headers every request to the fake server needs, with a test key.
const HEAD: &str = "anthropic-version: 2026-10-21\r\naccept: application/json\r\nanthropic-beta: managed-agents-2026-04-01\r\nauthorization: Bearer sk-test\r\n";

/// Sends `raw` to `url` and returns the whole response; fails instead of waiting forever.
fn raw(url: &str, raw: &str) -> String {
    let mut stream = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn serves_accounts_over_http_and_records_every_request() {
    let server = serve(FakeAccount::new());
    assert!(server.url().starts_with("http://127.0.0.1:"));
    server.account().create_agent(agent("researcher"));
    let response = raw(
        server.url(),
        "GET /v1/agents?limit=100&page=0%7Climit%3D100 HTTP/1.1\r\nHost: x\r\nAnthropic-Version: 2026-10-21\r\naccept: application/json\r\nanthropic-beta: managed-agents-2026-04-01\r\nauthorization: Bearer sk-ant-canary-5e1b7c\r\n\r\n",
    );
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(
        head.contains("\r\nconnection: close")
            && head.contains(&format!("content-length: {}", body.len()))
    );
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap()["data"][0]["id"],
        "agent_test0001"
    );
    let recorded = server.requests()[0].clone();
    assert_eq!(
        recorded.query,
        [
            ("limit".to_string(), "100".to_string()),
            ("page".to_string(), "0|limit=100".to_string())
        ]
    );
    assert!(recorded.headers.contains(&(
        "authorization".to_string(),
        "Bearer sk-ant-canary-5e1b7c".to_string()
    )));
    assert!(
        recorded
            .headers
            .contains(&("anthropic-version".to_string(), "2026-10-21".to_string()))
    );
    assert_eq!(
        server.calls(),
        ["GET /v1/agents?limit=100&page=0%7Climit%3D100"]
    );
    let printed = format!("{:?} {}", server.requests(), call_line(&recorded));
    assert!(
        !printed.contains("canary") && !printed.contains("2026-10-21"),
        "printing a recorded request shows no header value"
    );
    let refused = raw(
        server.url(),
        "GET /v1/agents HTTP/1.1\r\nHost: x\r\nauthorization: Bearer sk-test\r\n\r\n",
    );
    assert!(
        refused.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{refused}"
    );
    raw(
        server.url(),
        &format!("GET /v1/agents?limit=100&page=0|limit=100 HTTP/1.1\r\n{HEAD}\r\n"),
    );
    assert_eq!(
        server.calls()[2..],
        ["GET /v1/agents?limit=100&page=0|limit=100"],
        "queries show as sent"
    );
    assert_eq!(server.requests()[2].query, recorded.query);
    let address = server.url().trim_start_matches("http://").to_string();
    drop(server);
    assert!(
        TcpStream::connect(address).is_err(),
        "the server stops when dropped"
    );
}

#[test]
fn routes_each_key_to_its_workspace() {
    let shared = Arc::new(FakeAccount::named("one"));
    let other = Arc::new(FakeAccount::named("two"));
    let server = serve_workspaces(vec![
        ("sk-a", shared.clone()),
        ("sk-b", shared.clone()),
        ("sk-c", other.clone()),
    ]);
    let get = |key: &str| {
        let body = r#"{"name":"a","model":"claude-opus-5-5"}"#;
        raw(
            server.url(),
            &format!(
                "POST /v1/agents HTTP/1.1\r\nanthropic-version: 2026-10-21\r\naccept: application/json\r\nanthropic-beta: managed-agents-2026-04-01\r\ncontent-type: application/json\r\ncontent-length: {}\r\nauthorization: Bearer {key}\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    assert!(get("sk-a").contains("\"agent_one0001\""));
    assert!(get("sk-b").contains("\"agent_one0002\""));
    assert!(get("sk-c").contains("\"agent_two0001\""));
    assert!(get("sk-nope").starts_with("HTTP/1.1 401 Unauthorized\r\n"));
    let keyless = raw(
        server.url(),
        "GET /v1/agents HTTP/1.1\r\nanthropic-version: 2026-10-21\r\naccept: application/json\r\nanthropic-beta: managed-agents-2026-04-01\r\n\r\n",
    );
    assert!(
        keyless.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{keyless}"
    );
    assert_eq!((shared.agents().len(), other.agents().len()), (2, 1));
    assert_eq!(server.requests().len(), 5);
}

#[test]
fn normalizes_urls_the_way_vault_credentials_match() {
    use escadre_claude_managed_agents::normalize_url;
    for (written, normal) in [
        ("https://mcp.example.com/mcp", "https://mcp.example.com/mcp"),
        (
            "HTTPS://MCP.Example.COM:443/mcp/",
            "https://mcp.example.com/mcp",
        ),
        ("http://Docs.Example:80/", "http://docs.example"),
        (
            "https://mcp.example.com:8443/MCP//",
            "https://mcp.example.com:8443/MCP",
        ),
        (
            "https://mcp.example.com/a/?q=1",
            "https://mcp.example.com/a?q=1",
        ),
        (
            "https://User@MCP.example.com/",
            "https://User@mcp.example.com",
        ),
    ] {
        assert_eq!(normalize_url(written), normal, "{written}");
    }
}

#[test]
fn never_waits_forever_for_a_client() {
    let server = serve(FakeAccount::new());
    let address = server.url().trim_start_matches("http://").to_string();
    let mut half = TcpStream::connect(&address).unwrap();
    half.write_all(b"GET /v1/agents HTTP/1.1\r\nanthropic-version: 2026-10-21\r\n")
        .unwrap();
    let (sent, answered) = mpsc::channel();
    let url = server.url().to_string();
    std::thread::spawn(move || {
        let _ = sent.send(raw(&url, &format!("GET /v1/agents HTTP/1.1\r\n{HEAD}\r\n")));
    });
    let answer = answered
        .recv_timeout(Duration::from_secs(30))
        .expect("a request sent halfway holds up the next one");
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    assert_eq!(
        server.calls(),
        ["GET /v1/agents"],
        "half a request isn't one"
    );
    let _silent = TcpStream::connect(&address).unwrap();
    let (stopped, gone) = mpsc::channel();
    std::thread::spawn(move || {
        drop(server);
        let _ = stopped.send(());
    });
    gone.recv_timeout(Duration::from_secs(30))
        .expect("a client that sends nothing holds up drop");
    drop(half);
}

#[test]
fn answers_only_the_methods_the_api_has() {
    let server = serve(FakeAccount::new());
    let agent = server.account().create_agent(agent("researcher"));
    let (skill, _) = server
        .account()
        .upload_skill("s", &[("s/SKILL.md", "---\nname: s\ndescription: S.\n---")]);
    for line in [
        format!("PUT /v1/skills/{skill}"),
        format!("PATCH /v1/agents/{agent}"),
        "HEAD /v1/agents".to_string(),
    ] {
        let answer = raw(server.url(), &format!("{line} HTTP/1.1\r\n{HEAD}\r\n"));
        assert!(
            answer.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
            "{line}: {answer}"
        );
    }
    assert!(
        server.calls().is_empty(),
        "nothing it can't route is recorded"
    );
    let account = server.account();
    let delete = request(Method::Delete, &format!("/v1/agents/{agent}"), &[], None);
    let (status, body) = send(account, &delete);
    assert_eq!(
        (status, body["error"]["message"].clone()),
        (405, json!("method not allowed")),
        "agents have no delete"
    );
    let get_archive = request(
        Method::Get,
        &format!("/v1/agents/{agent}/archive"),
        &[],
        None,
    );
    assert_eq!(send(account, &get_archive).0, 405);
    assert_eq!(account.agents()[0]["archived"], false);
    assert_eq!(account.skills().len(), 1);
}

#[test]
fn refuses_agents_the_api_refuses() {
    let account = FakeAccount::new();
    let (skill, _) =
        account.upload_skill("s", &[("s/SKILL.md", "---\nname: s\ndescription: S.\n---")]);
    let base = || agent("researcher");
    let with = |key: &str, value: Value| {
        let mut config = base();
        config[key] = value;
        config
    };
    let server =
        |name: &str| json!({ "name": name, "type": "url", "url": "https://mcp.example.com/mcp" });
    let toolset = |name: &str| json!({ "type": "mcp_toolset", "mcp_server_name": name });
    let builtin =
        |config: Value| json!([{ "type": "agent_toolset_20260401", "configs": [config] }]);
    let many: Vec<Value> = (0..21).map(|i| server(&format!("s{i}"))).collect();
    let many_sets: Vec<Value> = (0..21).map(|i| toolset(&format!("s{i}"))).collect();
    let mut many_servers = with("mcp_servers", json!(many));
    many_servers["tools"] = json!(many_sets);
    let mut twice = with("mcp_servers", json!([server("docs"), server("docs")]));
    twice["tools"] = json!([toolset("docs")]);
    let mut stdio = with(
        "mcp_servers",
        json!([{ "name": "docs", "type": "stdio", "command": "x" }]),
    );
    stdio["tools"] = json!([toolset("docs")]);
    let mut long_url = with(
        "mcp_servers",
        json!([{ "name": "docs", "type": "url", "url": format!("https://e.example/{}", "a".repeat(2048)) }]),
    );
    long_url["tools"] = json!([toolset("docs")]);
    let metadata: serde_json::Map<String, Value> =
        (0..17).map(|i| (format!("k{i}"), json!("v"))).collect();
    let cases = [
        (
            with("tools", json!([toolset("docs")])),
            "tools: mcp_toolset docs names no server in mcp_servers",
        ),
        (many_servers, "mcp_servers: at most 20 servers"),
        (twice, "mcp_servers: docs is declared twice"),
        (stdio, "mcp_servers: every server is {name, type: url, url}"),
        (long_url, "mcp_servers: a url has at most 2048 characters"),
        (
            with("tools", builtin(json!({ "name": "web-fetch" }))),
            "tools: web-fetch isn't a tool of agent_toolset_20260401",
        ),
        (
            with(
                "tools",
                builtin(json!({ "name": "bash", "permission_policy": { "type": "deny" } })),
            ),
            "tools: permission_policy is always_allow, always_ask or auto",
        ),
        (
            with("tools", builtin(json!({ "name": "bash", "enabled": "no" }))),
            "tools: enabled is true or false",
        ),
        (
            with(
                "tools",
                json!([{ "type": "agent_toolset_20260401", "default_config": { "permission_policy": { "type": "never" } } }]),
            ),
            "tools: permission_policy is always_allow, always_ask or auto",
        ),
        (
            with("tools", json!([{ "type": "bash_20250124" }])),
            "tools: bash_20250124 isn't a tool type",
        ),
        (
            with("metadata", json!(metadata)),
            "metadata: at most 16 keys",
        ),
        (
            with("metadata", json!({ "k".repeat(65): "v" })),
            "metadata: keys have 1 to 64 characters",
        ),
        (
            with("metadata", json!({ "k": "v".repeat(513) })),
            "metadata: values are strings of at most 512 characters",
        ),
        (
            with("metadata", json!({ "k": 1 })),
            "metadata: values are strings of at most 512 characters",
        ),
        (
            with("name", json!("n".repeat(257))),
            "name: must have 1 to 256 characters",
        ),
        (
            with("system", json!("s".repeat(100_001))),
            "system: must have at most 100000 characters",
        ),
        (
            with("description", json!("d".repeat(2049))),
            "description: must have at most 2048 characters",
        ),
        (
            with("model", json!({ "speed": "fast" })),
            "model: must be a model id or an object with an id",
        ),
        (
            with(
                "skills",
                json!([{ "type": "custom", "skill_id": "skill_nope" }]),
            ),
            "skills: skill not found",
        ),
        (
            with(
                "skills",
                json!([{ "type": "anthropic", "skill_id": "nope" }]),
            ),
            "skills: skill not found",
        ),
        (
            with("skills", json!([{ "type": "mine", "skill_id": skill }])),
            "skills: a reference is {type: custom or anthropic, skill_id, version}",
        ),
        (
            with("execution_identity", json!({ "type": "aws_role" })),
            "execution_identity: is service_account, or aws_role with a role_arn",
        ),
        (
            with("multiagent", json!("yes")),
            "multiagent: must be an object or null",
        ),
        (with("id", json!("agent_mine")), "id: unknown field"),
        (with("version", json!(1)), "version: unknown field"),
    ];
    for (config, message) in cases {
        assert_refused(
            send(
                &account,
                &request(Method::Post, "/v1/agents", &[], Some(config)),
            ),
            message,
        );
    }
    let mut docs = with("mcp_servers", json!([server("docs")]));
    docs["tools"] = json!([toolset("docs")]);
    let (status, created) = send(
        &account,
        &request(Method::Post, "/v1/agents", &[], Some(docs)),
    );
    assert_eq!(status, 200, "{created}");
    let path = format!("/v1/agents/{}", created["id"].as_str().unwrap());
    for (update, message) in [
        (
            json!({ "mcp_servers": [] }),
            "tools: mcp_toolset docs names no server in mcp_servers",
        ),
        (json!({ "name": "" }), "name: must have 1 to 256 characters"),
        (
            json!({ "metadata": { "k": 1 } }),
            "metadata: values are strings of at most 512 characters",
        ),
        (
            json!({ "version": 0 }),
            "version: must be an integer of at least 1",
        ),
        (
            json!({ "version": "1" }),
            "version: must be an integer of at least 1",
        ),
        (json!({ "colour": "blue" }), "colour: unknown field"),
    ] {
        assert_refused(
            send(&account, &request(Method::Post, &path, &[], Some(update))),
            message,
        );
    }
    let (_, agent) = send(&account, &request(Method::Get, &path, &[], None));
    assert_eq!(
        (
            agent["version"].clone(),
            agent["mcp_servers"][0]["name"].clone()
        ),
        (json!(1), json!("docs"))
    );
}

#[test]
fn refuses_skills_the_api_refuses() {
    let account = FakeAccount::new();
    let skill_md = |front: &str| BODY.replace("name: cite\ndescription: Cite sources.", front);
    let big = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite/SKILL.md\"\r\n\r\n---\nname: cite\ndescription: Cite.\n---\r\n--b1\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite/big.bin\"\r\n\r\n{}\r\n--b1--\r\n",
        "x".repeat(30_000_000)
    );
    for (body, message) in [
        (
            BODY.replace("cite/SKILL.md", "cite/README.md"),
            "a skill is one directory holding SKILL.md",
        ),
        (
            BODY.replace("cite/SKILL.md", "SKILL.md"),
            "a skill is one directory holding SKILL.md",
        ),
        (
            skill_md("name: cite"),
            "SKILL.md needs front matter with a name and a description",
        ),
        (
            BODY.replace(
                "---\nname: cite\ndescription: Cite sources.\n---",
                "name: cite",
            ),
            "SKILL.md needs front matter with a name and a description",
        ),
        (
            skill_md("name: Cite Sources\ndescription: Cite."),
            "SKILL.md: name has at most 64 lowercase letters, digits and hyphens, without anthropic or claude",
        ),
        (
            skill_md("name: claude-cite\ndescription: Cite."),
            "SKILL.md: name has at most 64 lowercase letters, digits and hyphens, without anthropic or claude",
        ),
        (
            skill_md(&format!("name: {}\ndescription: Cite.", "c".repeat(65))),
            "SKILL.md: name has at most 64 lowercase letters, digits and hyphens, without anthropic or claude",
        ),
        (
            skill_md("name: cite\ndescription: Use <b>bold</b>."),
            "SKILL.md: description has 1 to 1024 characters and no XML tags",
        ),
        (
            skill_md(&format!("name: cite\ndescription: {}", "d".repeat(1025))),
            "SKILL.md: description has 1 to 1024 characters and no XML tags",
        ),
        (
            BODY.replace("escadre:researcher/cite@sha256-1", &"l".repeat(256)),
            "display_name: at most 255 characters",
        ),
        (big, "a skill holds under 30 MB"),
        (
            BODY.replace("filename=\"cite/notes/a.md\"", "filename=\"cite/a\"b.md\""),
            "the multipart body can't be read",
        ),
    ] {
        assert_refused(upload(&account, &body), message);
    }
    assert!(account.skills().is_empty());
    let quoted = BODY.replace(
        "filename=\"cite/notes/a.md\"",
        "filename=\"cite/notes/a; \\\"b\\\".md\"",
    );
    let quoted = quoted.replace(
        "description: Cite sources.",
        "description: \"Cite: a <= b.\"",
    );
    let (status, skill) = upload(&account, &quoted);
    assert_eq!(status, 200, "{skill}");
    assert_eq!(
        account.skill_files(skill["id"].as_str().unwrap())[1].0,
        "cite/notes/a; \"b\".md"
    );
}

#[test]
fn serves_only_requests_that_carry_a_key() {
    let server = serve(FakeAccount::new());
    let head = "anthropic-version: 2026-10-21\r\naccept: application/json\r\nanthropic-beta: managed-agents-2026-04-01\r\n";
    for auth in [
        "",
        "authorization: Bearer \r\n",
        "authorization: Basic c2stdGVzdA==\r\n",
    ] {
        let answer = raw(
            server.url(),
            &format!("GET /v1/agents HTTP/1.1\r\n{head}{auth}\r\n"),
        );
        assert!(
            answer.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
            "{auth}: {answer}"
        );
        assert!(answer.contains("\"authentication_error\""), "{answer}");
    }
    let answer = raw(
        server.url(),
        &format!("GET /v1/agents HTTP/1.1\r\n{HEAD}\r\n"),
    );
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    assert_eq!(
        server.requests().len(),
        4,
        "refused requests are recorded too"
    );
}

#[test]
fn refuses_http_it_cant_read() {
    let server = serve(FakeAccount::new());
    for (sent, status) in [
        (
            format!("POST /v1/skills HTTP/1.1\r\n{HEAD}content-length: 31000001\r\n\r\n"),
            "413 Payload Too Large",
        ),
        (
            format!("GET /v1/agents HTTP/1.1\r\n{HEAD}no colon here\r\n\r\n"),
            "400 Bad Request",
        ),
        (
            format!("GET /v1/agents HTTP/1.1\r\n{HEAD}bad name: x\r\n\r\n"),
            "400 Bad Request",
        ),
        (
            format!("GET /v1/agents HTTP/1.1\r\n{HEAD}content-length: ten\r\n\r\n"),
            "400 Bad Request",
        ),
        (
            format!(
                "POST /v1/agents HTTP/1.1\r\n{HEAD}transfer-encoding: chunked\r\n\r\n0\r\n\r\n"
            ),
            "400 Bad Request",
        ),
        (format!("GET /v1/agents\r\n{HEAD}\r\n"), "400 Bad Request"),
    ] {
        let answer = raw(server.url(), &sent);
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}\r\n")),
            "{sent}: {answer}"
        );
    }
    assert!(
        server.calls().is_empty(),
        "what it can't read isn't recorded"
    );
}

#[test]
fn lists_the_prebuilt_skills_unless_asked_for_custom_ones() {
    let account = FakeAccount::new();
    let (custom, _) =
        account.upload_skill("s", &[("s/SKILL.md", "---\nname: s\ndescription: S.\n---")]);
    let list =
        |query: &[(&str, &str)]| send(&account, &request(Method::Get, "/v1/skills", query, None));
    let (_, all) = list(&[]);
    assert_eq!(ids(&all), ["xlsx", "pptx", "docx", "pdf", custom.as_str()]);
    assert_eq!(all["data"][0]["source"], json!({ "type": "anthropic" }));
    assert_eq!(
        ids(&list(&[("source", "anthropic")]).1),
        ["xlsx", "pptx", "docx", "pdf"]
    );
    assert_eq!(ids(&list(&[("source", "custom")]).1), [custom]);
    assert_refused(
        list(&[("source", "mine")]),
        "source: must be custom or anthropic",
    );
    assert_eq!(list(&[("limit", "1000")]).0, 200);
    for limit in ["1001", "0"] {
        assert_refused(list(&[("limit", limit)]), "limit: must be from 1 to 1000");
    }
    let config = json!({ "name": "r", "model": "claude-opus-5-5", "skills": [{ "type": "anthropic", "skill_id": "xlsx" }] });
    let (status, created) = send(
        &account,
        &request(Method::Post, "/v1/agents", &[], Some(config)),
    );
    assert_eq!(
        (status, created["skills"][0]["skill_id"].clone()),
        (200, json!("xlsx"))
    );
    assert_eq!(
        account.skills().len(),
        1,
        "only custom skills are the account's"
    );
}

#[test]
fn takes_every_prebuilt_skill_on_create_and_update() {
    let account = FakeAccount::new();
    for skill in ["xlsx", "pptx", "docx", "pdf"] {
        let reference = json!([{ "type": "anthropic", "skill_id": skill }]);
        let config = json!({ "name": "r", "model": "claude-opus-5-5", "skills": reference });
        let (status, created) = send(
            &account,
            &request(Method::Post, "/v1/agents", &[], Some(config)),
        );
        assert_eq!(status, 200, "{skill}: {created}");
        let update = |id: &str, version: u64| {
            send(
                &account,
                &request(
                    Method::Post,
                    &format!("/v1/agents/{id}"),
                    &[],
                    Some(json!({ "system": format!("v{version}"), "version": version })),
                ),
            )
        };
        let (status, updated) = update(created["id"].as_str().unwrap(), 1);
        assert_eq!(
            (status, updated["version"].clone()),
            (200, json!(2)),
            "{skill}: {updated}"
        );
        let edited = account.create_agent(agent("edited"));
        account.edit_agent(&edited, |config| {
            config.insert("skills".into(), reference.clone());
        });
        let (status, updated) = update(&edited, 2);
        assert_eq!(
            (status, updated["skills"].clone()),
            (200, reference),
            "{skill} set outside Escadre: {updated}"
        );
    }
}
