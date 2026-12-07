//! The account transport (M6 spec §3.1, §3.4): base URLs, request checks, the key, retries.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::CLOUD;
use escadre_core::{AccountTransport, ApiClient, ApiService, Sleeper, base_url, request_url};
use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport, Method};
use escadre_provider::{Diagnostic, Error, Secret};

#[test]
fn picks_the_base_url_the_way_the_spec_says() {
    let pick = |value: Option<&str>| {
        let env: BTreeMap<String, String> = value
            .map(|v| ("ESCADRE_CLOUD_BASE_URL".to_string(), v.to_string()))
            .into_iter()
            .collect();
        base_url(&CLOUD, &env)
    };
    for (written, effective) in [
        (None, "https://api.cloud.test"),
        (Some(""), "https://api.cloud.test"),
        (Some("   "), "https://api.cloud.test"),
        (Some(" http://127.0.0.1:4010/ "), "http://127.0.0.1:4010"),
        (Some("http://127.0.0.1"), "http://127.0.0.1"),
        (Some("http://[::1]:9/v1-proxy//"), "http://[::1]:9/v1-proxy"),
        (
            Some("https://gw.corp.example:8443/cloud"),
            "https://gw.corp.example:8443/cloud",
        ),
        (Some("https://[2001:db8::1]/"), "https://[2001:db8::1]"),
        (Some("https://10.0.0.7"), "https://10.0.0.7"),
    ] {
        assert_eq!(pick(written), Ok(effective.to_string()), "{written:?}");
    }
    let refused = Diagnostic::error(
        "api/base-url",
        "ESCADRE_CLOUD_BASE_URL should be an https:// URL, or http:// on 127.0.0.1 or [::1], without a user, query or fragment",
    )
    .with_fix("fix it, or unset it");
    for written in [
        "http://example.com",
        "http://localhost:4010",
        "http://127.0.0.2",
        "http://127.0.0.1.example.com",
        "https://user@host",
        "https://user:pw@host/x",
        "https://host?x=1",
        "https://host/#top",
        "https://",
        "https://:443",
        "https://host:0",
        "https://host:99999",
        "https://host:x",
        "https://ho st",
        "HTTPS://host",
        "ftp://host",
        "api.cloud.test",
        "https://[::1",
    ] {
        assert_eq!(
            pick(Some(written)),
            Err(Box::new(refused.clone())),
            "{written:?}"
        );
    }
}

#[test]
fn builds_urls_with_encoded_queries() {
    assert_eq!(
        request_url("http://127.0.0.1:9", "/v1/agents", &[]),
        "http://127.0.0.1:9/v1/agents"
    );
    let query = vec![
        ("source".to_string(), "custom".to_string()),
        ("limit".to_string(), "100".to_string()),
        ("page".to_string(), "a b/c+d=é~_.-".to_string()),
    ];
    assert_eq!(
        request_url("https://gw.example/cloud", "/v1/skills", &query),
        "https://gw.example/cloud/v1/skills?source=custom&limit=100&page=a%20b%2Fc%2Bd%3D%C3%A9~_.-"
    );
}

type Exchange = (Method, String, Vec<(String, String)>, Vec<u8>);

/// Answers with `responses` in order (the last one repeats), or fails every exchange with `fail`.
#[derive(Clone, Default)]
struct Scripted {
    responses: Arc<Mutex<Vec<HttpResponse>>>,
    seen: Arc<Mutex<Vec<Exchange>>>,
    fail: Option<String>,
    proxy: Option<String>,
}

impl ApiClient for Scripted {
    fn exchange(
        &self,
        method: Method,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<HttpResponse, String> {
        self.seen
            .lock()
            .unwrap()
            .push((method, url.into(), headers.to_vec(), body.to_vec()));
        if let Some(error) = &self.fail {
            return Err(error.clone());
        }
        let mut responses = self.responses.lock().unwrap();
        Ok(if responses.len() > 1 {
            responses.remove(0)
        } else {
            responses[0].clone()
        })
    }
    fn proxy(&self) -> Option<String> {
        self.proxy.clone()
    }
}

#[derive(Clone, Default)]
struct Waits(Arc<Mutex<Vec<u64>>>);

impl Sleeper for Waits {
    fn sleep(&self, seconds: u64) {
        self.0.lock().unwrap().push(seconds);
    }
}

fn response(status: u16, retry_after: Option<&str>) -> HttpResponse {
    HttpResponse {
        status,
        headers: retry_after
            .map(|v| ("retry-after".to_string(), v.to_string()))
            .into_iter()
            .collect(),
        body: format!("{{\"status\":{status}}}").into_bytes(),
    }
}

/// `cloud` with the routes of an agents API.
const AGENTS: ApiService = ApiService {
    routes: &["/v1/agents", "/v1/skills"],
    ..CLOUD
};

fn transport(client: &Scripted, waits: &Waits, base: &str) -> AccountTransport {
    AccountTransport::new(
        AGENTS,
        base.into(),
        Secret::new("sk-canary-5e1b7c".into()),
        Box::new(client.clone()),
        Arc::new(waits.clone()),
    )
}

fn list() -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        path: "/v1/agents".into(),
        query: vec![("limit".into(), "100".into())],
        headers: vec![("accept".into(), "application/json".into())],
        body: Vec::new(),
    }
}

#[test]
fn adds_the_key_and_sends_requests_as_given() {
    let client = Scripted {
        responses: Arc::new(Mutex::new(vec![response(200, None)])),
        ..Scripted::default()
    };
    let waits = Waits::default();
    let account = transport(&client, &waits, "http://127.0.0.1:9");
    assert_eq!(account.send(&list()), Ok(response(200, None)));
    let create = HttpRequest {
        method: Method::Post,
        path: "/v1/agents".into(),
        query: vec![],
        headers: vec![("content-type".into(), "application/json".into())],
        body: b"{}".to_vec(),
    };
    account.send(&create).unwrap();
    let bearer = (
        "authorization".to_string(),
        "Bearer sk-canary-5e1b7c".to_string(),
    );
    assert_eq!(
        *client.seen.lock().unwrap(),
        [
            (
                Method::Get,
                "http://127.0.0.1:9/v1/agents?limit=100".to_string(),
                vec![
                    ("accept".to_string(), "application/json".to_string()),
                    bearer.clone()
                ],
                vec![],
            ),
            (
                Method::Post,
                "http://127.0.0.1:9/v1/agents".to_string(),
                vec![
                    ("content-type".to_string(), "application/json".to_string()),
                    bearer
                ],
                b"{}".to_vec(),
            ),
        ]
    );
    assert!(waits.0.lock().unwrap().is_empty());
}

#[test]
fn refuses_requests_it_wont_forward() {
    let client = Scripted {
        responses: Arc::new(Mutex::new(vec![response(200, None)])),
        ..Scripted::default()
    };
    let account = transport(&client, &Waits::default(), "http://127.0.0.1:9");
    let refused = Err(Error::from(Diagnostic::error(
        "provider/bad-request",
        "cloud sent a request Escadre won't forward",
    )));
    let mut bad_path = list();
    bad_path.path = "//evil.example/v1/agents".into();
    let mut bad_header = list();
    bad_header
        .headers
        .push(("X-Api-Key".into(), "sk-other".into()));
    let mut split = list();
    split.headers[0].1 = "application/json\r\nauthorization: Bearer x".into();
    for request in [bad_path, bad_header, split] {
        assert_eq!(account.send(&request), refused);
    }
    assert!(client.seen.lock().unwrap().is_empty(), "nothing was sent");
}

#[test]
fn sends_only_to_the_services_routes() {
    let client = Scripted {
        responses: Arc::new(Mutex::new(vec![response(200, None)])),
        ..Scripted::default()
    };
    let account = transport(&client, &Waits::default(), "http://127.0.0.1:9");
    let at = |path: &str| HttpRequest {
        path: path.into(),
        ..list()
    };
    let routes = [
        "/v1/agents",
        "/v1/agents/agent_01",
        "/v1/agents/agent_01/archive",
        "/v1/skills",
        "/v1/skills/skill_01",
    ];
    for path in routes {
        assert_eq!(account.send(&at(path)), Ok(response(200, None)), "{path}");
    }
    let refused = Err(Error::from(Diagnostic::error(
        "provider/bad-request",
        "cloud sent a request Escadre won't forward",
    )));
    for path in [
        "/",
        "/v1",
        "/v1/",
        "/v1/docs",
        "/v1/agentsx",
        "/v1/agents-old/agent_01",
        "/v1/skill",
        "/v2/agents",
        "/V1/Agents",
        "/api/v1/agents",
        "/v1/agents/../vaults/vlt_01",
        "/v1/skills/./skill_01",
        "/v1/agents/%2e%2e/vaults",
    ] {
        assert_eq!(account.send(&at(path)), refused, "{path}");
    }
    let sent: Vec<String> = client
        .seen
        .lock()
        .unwrap()
        .iter()
        .map(|(_, url, _, _)| url.clone())
        .collect();
    let expected: Vec<String> = routes
        .iter()
        .map(|path| format!("http://127.0.0.1:9{path}?limit=100"))
        .collect();
    assert_eq!(sent, expected, "nothing else was sent");
}

#[test]
fn retries_what_the_api_says_to_retry() {
    let run = |script: Vec<HttpResponse>| {
        let client = Scripted {
            responses: Arc::new(Mutex::new(script)),
            ..Scripted::default()
        };
        let waits = Waits::default();
        let got = transport(&client, &waits, "http://127.0.0.1:9")
            .send(&list())
            .unwrap()
            .status;
        let sent = client.seen.lock().unwrap().len();
        let waited = waits.0.lock().unwrap().clone();
        (got, sent, waited)
    };
    let ok = || response(200, None);
    assert_eq!(
        run(vec![response(529, None), response(529, None), ok()]),
        (200, 3, vec![1, 2])
    );
    assert_eq!(run(vec![response(529, None)]), (529, 3, vec![1, 2]));
    assert_eq!(
        run(vec![
            response(429, Some("3")),
            response(429, Some("0")),
            ok()
        ]),
        (200, 3, vec![3, 0])
    );
    assert_eq!(run(vec![response(429, Some("10"))]), (429, 3, vec![10, 10]));
    assert_eq!(
        run(vec![response(429, Some(" 2 ")), ok()]),
        (200, 2, vec![2])
    );
    assert_eq!(
        run(vec![response(529, None), response(429, Some("1")), ok()]),
        (200, 3, vec![1, 1])
    );
    // A spend-cap 429 has no retry-after, and any other value counts as absent.
    for absent in [
        None,
        Some("11"),
        Some("1.5"),
        Some("-1"),
        Some(""),
        Some("Wed, 21 Oct 2026 07:28:00 GMT"),
    ] {
        assert_eq!(
            run(vec![response(429, absent), ok()]),
            (429, 1, vec![]),
            "{absent:?}"
        );
    }
    assert_eq!(run(vec![response(500, None), ok()]), (500, 1, vec![]));
    assert_eq!(run(vec![response(503, Some("1")), ok()]), (503, 1, vec![]));
}

#[test]
fn says_which_account_it_couldnt_reach() {
    let failing = |proxy: Option<&str>| Scripted {
        fail: Some("Connection refused (os error 61)".into()),
        proxy: proxy.map(String::from),
        ..Scripted::default()
    };
    let fix = "check your network connection, and ESCADRE_CLOUD_BASE_URL if you set it";
    assert_eq!(
        transport(&failing(None), &Waits::default(), "http://127.0.0.1:9").send(&list()),
        Err(Error::from(
            Diagnostic::error(
                "api/unreachable",
                "can't reach http://127.0.0.1:9: Connection refused (os error 61)"
            )
            .with_fix(fix)
        ))
    );
    assert_eq!(
        transport(
            &failing(Some("http://***@proxy.corp:3128")),
            &Waits::default(),
            "https://api.cloud.test"
        )
        .send(&list()),
        Err(Error::from(
            Diagnostic::error(
                "api/unreachable",
                "can't reach https://api.cloud.test through proxy http://***@proxy.corp:3128: Connection refused (os error 61)"
            )
            .with_fix(fix)
        ))
    );
}

/// Connects every account to `Scripted`.
struct To(Scripted);

impl escadre_core::Connector for To {
    fn connect(&self, _base_url: &str) -> escadre_provider::Result<Box<dyn ApiClient>> {
        Ok(Box::new(self.0.clone()))
    }
}

/// DECISIONS 73 (R11): a command that only reads sends `GET`s, and nothing else ever leaves.
#[test]
fn sends_gets_only_when_a_command_only_reads() {
    let client = Scripted {
        responses: Arc::new(Mutex::new(vec![response(200, None)])),
        ..Scripted::default()
    };
    let write = |method| HttpRequest {
        method,
        path: "/v1/agents/agent_1".into(),
        query: vec![],
        headers: vec![],
        body: Vec::new(),
    };
    let refused = |method: &str| {
        Err(Error::from(Diagnostic::error(
            "provider/bad-request",
            format!("cloud sent a {method} request, and this command only reads"),
        )))
    };
    let account = transport(&client, &Waits::default(), "http://127.0.0.1:9").get_only();
    assert_eq!(account.send(&write(Method::Post)), refused("POST"));
    assert_eq!(account.send(&write(Method::Delete)), refused("DELETE"));
    assert!(client.seen.lock().unwrap().is_empty(), "nothing sent");
    assert_eq!(account.send(&list()), Ok(response(200, None)));
    // Every transport of accounts made `get_only`.
    let use_ = escadre_core::AccountUse {
        service: AGENTS,
        key_var: "CLOUD_API_KEY".into(),
        target: None,
    };
    let env = BTreeMap::from([(
        "ESCADRE_CLOUD_BASE_URL".to_string(),
        "http://127.0.0.1:9".to_string(),
    )]);
    let reading = Scripted {
        responses: Arc::new(Mutex::new(vec![response(200, None)])),
        ..Scripted::default()
    };
    let accounts = escadre_core::Accounts::new(
        vec![use_],
        &env,
        Arc::new(To(reading.clone())),
        Arc::new(Waits::default()),
    )
    .get_only();
    accounts.add_keys(&BTreeMap::from([(
        "CLOUD_API_KEY".to_string(),
        "sk-canary-5e1b7c".to_string(),
    )]));
    let ctx = accounts.context("cloud", "CLOUD_API_KEY").unwrap();
    let http = ctx.http.unwrap();
    assert_eq!(http.send(&write(Method::Post)), refused("POST"));
    assert!(reading.seen.lock().unwrap().is_empty(), "nothing sent");
    assert_eq!(http.send(&list()), Ok(response(200, None)));
    assert_eq!(reading.seen.lock().unwrap().len(), 1);
}
