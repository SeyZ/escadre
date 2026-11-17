//! The HTTP contract of API providers (M6 spec §3.4, §4.1 to §4.3).

use escadre_provider::http::{HttpRequest, HttpResponse, Method, is_forwardable};
use escadre_provider::{
    Account, AgentSpec, ChangeAction, Diagnostic, FileSystem, HostInfo, Provider, ProviderContext,
    Resource, Result, Upload,
};
use serde_json::json;

fn get(path: &str, headers: &[(&str, &str)]) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        path: path.into(),
        query: vec![("limit".into(), "100".into())],
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: Vec::new(),
    }
}

#[test]
fn forwards_only_requests_the_transport_accepts() {
    let ok = [
        ("anthropic-version", "2026-10-21"),
        ("accept", "application/json"),
    ];
    assert!(is_forwardable(&get("/v1/agents", &ok)));
    assert!(is_forwardable(&get("/v1/agents/agent_01/archive", &[])));
    // Unreserved characters only, and a dot inside a segment takes no request elsewhere.
    for path in [
        "/v1/skills/skill.v2",
        "/v1/agents/..agent",
        "/v1/agents/AZaz09-._~",
    ] {
        assert!(is_forwardable(&get(path, &[])), "{path:?}");
    }
    for path in [
        "v1/agents",
        "",
        "//evil.example/v1/agents",
        "/v1//agents",
        "/v1/https://evil.example",
        "/v1/agents?limit=1",
        "/v1/agents#x",
        // Dot segments, which a server can resolve to another path, percent-encoded too.
        "/v1/agents/../vaults/vlt_01",
        "/v1/agents/..",
        "/v1/skills/./skill_01",
        "/v1/agents/.",
        "/./v1/agents",
        "/v1/agents/%2e%2e/vaults",
        "/v1/agents/%2E%2e",
        "/v1/agents/.%2E/vaults",
        "/v1/skills/%2e",
        // Anything a server could decode or resolve into a separator: only `/` and RFC 3986
        // unreserved characters go in a path.
        "/v1/agents/%2e%2e%2fvaults",
        "/v1/agents/..%2f..%2fvaults",
        "/v1/agents/%2E%2e%2F..%2Fvaults",
        "/v1/agents/%2e%2e%5cvaults",
        "/v1/agents/..\\vaults",
        "/v1/agents/..;/vaults",
        "/v1/agents/%252e%252e/vaults",
        "/v1/agents/a%2e",
        "/v1/agents/agent%00",
        "/v1/agents/agent\0",
        "/v1/agents/agent 01",
        "/v1/agents/agent\t01",
        "/v1/agents/\u{e9}",
        "/v1/agents/\u{2215}..\u{2215}vaults",
        "/v1/agents/agent_01;archive",
        "/v1/agents/agent_01:archive",
        "/v1/agents/@evil.example",
    ] {
        assert!(!is_forwardable(&get(path, &ok)), "{path:?}");
    }
    for name in [
        "authorization",
        "Authorization",
        "X-API-Key",
        "host",
        "Content-Length",
        "TRANSFER-ENCODING",
        "connection",
    ] {
        assert!(
            !is_forwardable(&get("/v1/agents", &[(name, "x")])),
            "{name}"
        );
    }
    for (name, value) in [
        ("accept", "application/json\r\nauthorization: Bearer x"),
        ("accept", "a\nb"),
        ("x-escadre\r\nauthorization", "x"),
    ] {
        assert!(
            !is_forwardable(&get("/v1/agents", &[(name, value)])),
            "{name:?}: {value:?}"
        );
    }
}

#[test]
fn names_methods_and_reads_response_headers() {
    let names: Vec<&str> = [Method::Get, Method::Post, Method::Delete]
        .into_iter()
        .map(Method::as_str)
        .collect();
    assert_eq!(names, ["GET", "POST", "DELETE"]);
    let response = HttpResponse {
        status: 429,
        headers: vec![
            ("retry-after".into(), "3".into()),
            ("retry-after".into(), "9".into()),
        ],
        body: Vec::new(),
    };
    assert_eq!(response.header("retry-after"), Some("3"));
    assert_eq!(response.header("content-type"), None);
}

#[test]
fn shows_neither_header_values_nor_bodies_in_debug() {
    const KEY: &str = "sk-ant-test-canary-3c9e";
    let mut request = get("/v1/agents", &[("authorization", &format!("Bearer {KEY}"))]);
    request.body = KEY.as_bytes().to_vec();
    let response = HttpResponse {
        status: 401,
        headers: vec![("request-id".into(), KEY.into())],
        body: format!("bad key {KEY}").into_bytes(),
    };
    for shown in [format!("{request:?}"), format!("{response:?}")] {
        assert!(!shown.contains(KEY), "a Debug shows the key");
    }
    assert_eq!(
        format!("{request:?}"),
        r#"HttpRequest { method: Get, path: "/v1/agents", query: [("limit", "100")], headers: ["authorization"], body: <23 bytes> }"#
    );
    assert_eq!(
        format!("{response:?}"),
        r#"HttpResponse { status: 401, headers: ["request-id"], body: <31 bytes> }"#
    );
}

#[test]
fn describes_accounts_with_the_spec_field_names() {
    let prod = Account {
        target: Some("prod".into()),
        key_var: "PROD_ANTHROPIC_API_KEY".into(),
        base_url: "https://api.anthropic.com".into(),
    };
    assert_eq!(
        serde_json::to_value(&prod).unwrap(),
        json!({ "target": "prod", "keyVar": "PROD_ANTHROPIC_API_KEY", "baseUrl": "https://api.anthropic.com" })
    );
    let default = Account {
        target: None,
        ..prod.clone()
    };
    assert_eq!(
        serde_json::to_value(&default).unwrap(),
        json!({ "keyVar": "PROD_ANTHROPIC_API_KEY", "baseUrl": "https://api.anthropic.com" })
    );
}

#[test]
fn counts_uploads_and_leaves_them_out_when_there_are_none() {
    let skill = Upload {
        path: "cite-sources/SKILL.md".into(),
        content: "---\nname: cite-sources\n".into(),
    };
    assert_eq!(
        format!("{skill:?}"),
        r#"Upload { path: "cite-sources/SKILL.md", content: <23 bytes> }"#
    );
    let mut resource = Resource {
        id: "claude-managed-agents://agents/researcher".into(),
        label: "agents/researcher".into(),
        content: "{}".into(),
        channel: None,
        uploads: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(&resource).unwrap(),
        json!({ "id": "claude-managed-agents://agents/researcher", "label": "agents/researcher", "content": "{}" })
    );
    resource.uploads.push(skill);
    assert_eq!(
        serde_json::to_value(&resource).unwrap()["uploads"],
        json!([{ "path": "cite-sources/SKILL.md", "content": "---\nname: cite-sources\n" }])
    );
    assert_eq!(
        format!("{resource:?}"),
        r#"Resource { id: "claude-managed-agents://agents/researcher", label: "agents/researcher", content: <2 bytes>, channel: None, uploads: <1 uploads> }"#
    );
    let wire = serde_json::to_value(&resource).unwrap();
    assert_eq!(serde_json::from_value::<Resource>(wire).unwrap(), resource);
}

struct Minimal;
struct NoFs;

impl FileSystem for NoFs {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        Ok(())
    }
}

impl Provider for Minimal {
    fn name(&self) -> &str {
        "minimal"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
}

#[test]
fn providers_have_no_note_and_no_warnings_unless_they_say_so() {
    let ctx = ProviderContext {
        fs: &NoFs,
        home: String::new(),
        env: Default::default(),
        env_present: Default::default(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let provider: Box<dyn Provider> = Box::new(Minimal);
    for action in [
        ChangeAction::Create,
        ChangeAction::Update,
        ChangeAction::Destroy,
    ] {
        assert_eq!(provider.apply_note("researcher", action, &ctx), Ok(None));
    }
    assert_eq!(provider.take_warnings(), vec![]);
}
