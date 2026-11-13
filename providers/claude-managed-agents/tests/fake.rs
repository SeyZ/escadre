//! The fake account and server behave as the verified sources say the API does (M6 spec §10).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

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
    let (status, refused) = list(&[("limit", "50"), ("page", "100|limit=100")]);
    assert_eq!(status, 400);
    assert_eq!(
        refused["error"]["message"],
        "this page cursor belongs to another query"
    );
    let (_, default) = list(&[]);
    assert_eq!(ids(&default).len(), 20);
    let (status, refused) = list(&[("limit", "101")]);
    assert_eq!(status, 400, "agents page by 100 at most");
    assert_eq!(refused["error"]["message"], "limit: must be from 1 to 100");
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
    let (status, _) = send(
        &account,
        &request(
            Method::Post,
            &format!("/v1/agents/{id}"),
            &[],
            Some(json!({ "system": "x" })),
        ),
    );
    assert_eq!(status, 400);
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
        json!({ "type": "error", "error": { "type": "conflict_error", "message": "the agent's version is not the one given" }, "request_id": "req_test409" })
    );
    let (status, _) = update(
        json!({ "mcp_servers": [{ "name": "docs", "type": "url", "url": "https://mcp.example.com/mcp" }] }),
    );
    assert_eq!(status, 400, "every server needs a toolset");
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
    let (status, _) = update(json!({ "model": null }));
    assert_eq!(status, 400);
}

const BODY: &str = "--b1\r\nContent-Disposition: form-data; name=\"display_name\"\r\n\r\nescadre:researcher/cite@sha256-1\r\n--b1\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite/SKILL.md\"\r\nContent-Type: application/octet-stream\r\n\r\n---\nname: cite\n---\r\n--b1\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"cite/notes/a.md\"\r\nContent-Type: application/octet-stream\r\n\r\nA\r\n--b1--\r\n";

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
                "---\nname: cite\n---".to_string()
            ),
            ("cite/notes/a.md".to_string(), "A".to_string())
        ]
    );
    let (status, _) = upload(&account, &BODY.replace("cite/notes", "other/notes"));
    assert_eq!(status, 400, "one top-level directory");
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
    assert_eq!(
        send(
            &account,
            &request(Method::Post, "/v1/agents", &[], Some(refer("skver_nope")))
        )
        .0,
        400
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
    assert_eq!(account.requests().len(), 5, "every request is recorded");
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
    let account = FakeAccount::new().without_pinned_versions();
    let (_, skill) = upload(&account, BODY);
    let pinned = json!({ "name": "r", "model": "m", "skills": [{ "type": "custom", "skill_id": skill["id"], "version": skill["latest_version_id"] }] });
    let (_, created) = send(
        &account,
        &request(Method::Post, "/v1/agents", &[], Some(pinned)),
    );
    assert_eq!(
        created["skills"],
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

/// Sends `raw` to `url` and returns the whole response.
fn raw(url: &str, raw: &str) -> String {
    let mut stream = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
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
    let recorded = &server.requests()[0];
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
    let printed = format!("{:?} {}", server.requests(), call_line(recorded));
    assert!(
        !printed.contains("canary") && !printed.contains("2026-10-21"),
        "printing a recorded request shows no header value"
    );
    let refused = raw(server.url(), "GET /v1/agents HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(
        refused.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{refused}"
    );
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
    assert_eq!((shared.agents().len(), other.agents().len()), (2, 1));
    assert_eq!(server.requests().len(), 4);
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
