//! The API client (M6 spec §3.5): one `ureq` agent per account, its proxy always chosen here.
//! `ureq`'s default would read `HTTP_PROXY` for every scheme and tunnel a plain `http://`
//! request, key included, through it in clear text.

use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

use escadre_core::{ApiClient, Connector};
use escadre_provider::http::{HttpResponse, Method};
use escadre_provider::{Diagnostic, Error, Result};

/// Builds each account's client from this process's environment.
pub struct UreqConnector {
    env: BTreeMap<String, String>,
}

impl UreqConnector {
    pub fn new(env: &BTreeMap<String, String>) -> UreqConnector {
        UreqConnector { env: env.clone() }
    }

    /// The first non-empty of `names`.
    fn first(&self, names: &[&'static str]) -> Option<(&'static str, &str)> {
        names.iter().find_map(|name| {
            self.env
                .get(*name)
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(|v| (*name, v))
        })
    }

    /// The proxy for `base_url`, with the variable it came from: none for `http://` (loopback),
    /// and for `https://` the first of `HTTPS_PROXY`, `https_proxy`, `ALL_PROXY`, `all_proxy`
    /// unless `NO_PROXY` (else `no_proxy`) matches its host. `HTTP_PROXY` is never read.
    fn proxy_for(&self, base_url: &str) -> Option<(&'static str, &str)> {
        if !base_url.starts_with("https://") {
            return None;
        }
        let (var, value) = self.first(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"])?;
        let bypass = self
            .first(&["NO_PROXY", "no_proxy"])
            .is_some_and(|(_, list)| no_proxy(list, host_of(base_url)));
        (!bypass).then_some((var, value))
    }
}

/// The host of a base URL Escadre accepted: `[::1]` keeps its brackets.
fn host_of(base_url: &str) -> &str {
    let rest = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or_default();
    match authority.strip_prefix('[') {
        Some(inner) => inner
            .find(']')
            .map_or(authority, |end| &authority[..end + 2]),
        None => authority.split(':').next().unwrap_or_default(),
    }
}

/// Whether `NO_PROXY`'s `list` exempts `host` (M6 spec §3.5): comma-separated entries, trimmed;
/// `*` matches every host; an entry, without a leading `.` and any `:port`, matches the host
/// when it's equal to it or the host ends with `.` plus the entry, ignoring case. CIDR entries
/// never match.
pub fn no_proxy(list: &str, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    list.split(',').map(str::trim).any(|entry| {
        if entry == "*" {
            return true;
        }
        if entry.is_empty() || entry.contains('/') {
            return false;
        }
        let entry = entry.strip_prefix('.').unwrap_or(entry);
        let name = match entry.strip_prefix('[') {
            Some(_) => entry.find(']').map_or(entry, |end| &entry[..end + 1]),
            None if entry.matches(':').count() == 1 => entry.split(':').next().unwrap_or(entry),
            None => entry,
        };
        let name = name.to_ascii_lowercase();
        !name.is_empty() && (host == name || host.ends_with(&format!(".{name}")))
    })
}

/// `value` with the userinfo of its authority written `***`.
pub fn mask_userinfo(value: &str) -> String {
    let (scheme, rest) = match value.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), value),
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    match authority.rfind('@') {
        Some(at) => format!("{scheme}***{}{path}", &authority[at..]),
        None => value.to_string(),
    }
}

impl Connector for UreqConnector {
    /// `api/proxy` for a proxy that isn't a `CONNECT` tunnel; a message (shown as
    /// `api/unreachable`) for any host but `127.0.0.1` and `[::1]` while
    /// `ESCADRE_TEST_LOOPBACK_ONLY` is set, so tests can't reach a real API.
    fn connect(&self, base_url: &str) -> Result<Box<dyn ApiClient>> {
        let host = host_of(base_url);
        if self.first(&["ESCADRE_TEST_LOOPBACK_ONLY"]).is_some()
            && host != "127.0.0.1"
            && host != "[::1]"
        {
            return Err(Error::Message(
                "ESCADRE_TEST_LOOPBACK_ONLY is set, so only 127.0.0.1 and [::1] are reachable"
                    .into(),
            ));
        }
        let refused = |message: String| {
            Error::from(Diagnostic::error("api/proxy", message).with_fix(format!(
                "use an http:// or https:// proxy, or add {host} to NO_PROXY"
            )))
        };
        let (proxy, shown) = match self.proxy_for(base_url) {
            None => (None, None),
            Some((var, value)) => match ureq::Proxy::new(value) {
                Ok(proxy)
                    if matches!(
                        proxy.protocol(),
                        ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https
                    ) =>
                {
                    (Some(proxy), Some(mask_userinfo(value)))
                }
                Ok(_) => {
                    let scheme = value.split("://").next().unwrap_or_default();
                    return Err(refused(format!(
                        "{var} uses {}, and Escadre sends the API key only through an http:// or https:// proxy tunnel",
                        scheme.to_ascii_lowercase()
                    )));
                }
                Err(_) => {
                    return Err(refused(format!("{var} isn't a proxy URL Escadre can read")));
                }
            },
        };
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(proxy)
            .https_only(base_url.starts_with("https://"))
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(120)))
            .user_agent(format!("escadre/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Ok(Box::new(UreqClient { agent, shown }))
    }
}

struct UreqClient {
    agent: ureq::Agent,
    /// The proxy, userinfo masked, for `api/unreachable`.
    shown: Option<String>,
}

/// Bodies the API sends are small; this keeps a broken one from filling memory.
const MAX_BODY: u64 = 64 * 1024 * 1024;

/// `request` with exactly `headers`, in order.
fn with_headers<B>(
    request: ureq::RequestBuilder<B>,
    headers: &[(String, String)],
) -> ureq::RequestBuilder<B> {
    headers.iter().fold(request, |request, (name, value)| {
        request.header(name, value)
    })
}

impl ApiClient for UreqClient {
    fn exchange(
        &self,
        method: Method,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> std::result::Result<HttpResponse, String> {
        let sent = match method {
            Method::Get => with_headers(self.agent.get(url), headers).call(),
            Method::Delete => with_headers(self.agent.delete(url), headers).call(),
            Method::Post => with_headers(self.agent.post(url), headers).send(body),
        };
        let mut response = sent.map_err(|e| e.to_string())?;
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_ascii_lowercase(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect();
        let mut body = Vec::new();
        response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .reader()
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
        Ok(HttpResponse {
            status: response.status().as_u16(),
            headers,
            body,
        })
    }

    fn proxy(&self) -> Option<String> {
        self.shown.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use super::*;

    fn connector(env: &[(&str, &str)]) -> UreqConnector {
        let env: BTreeMap<String, String> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        UreqConnector::new(&env)
    }

    /// Only parsed and compared: no test sends anything to it.
    const API: &str = "https://api.anthropic.com";

    #[test]
    fn never_proxies_a_loopback_base_url() {
        let all = [
            ("HTTP_PROXY", "http://127.0.0.1:1"),
            ("http_proxy", "http://127.0.0.1:1"),
            ("HTTPS_PROXY", "http://127.0.0.1:1"),
            ("ALL_PROXY", "socks5://127.0.0.1:1"),
        ];
        let c = connector(&all);
        assert_eq!(c.proxy_for("http://127.0.0.1:4010"), None);
        assert_eq!(c.proxy_for("http://[::1]:4010"), None);
        assert!(
            c.connect("http://127.0.0.1:4010")
                .unwrap()
                .proxy()
                .is_none()
        );
    }

    #[test]
    fn picks_https_proxy_before_all_proxy_and_never_http_proxy() {
        let pick = |env: &[(&str, &str)]| {
            connector(env)
                .proxy_for(API)
                .map(|(var, v)| (var, v.to_string()))
        };
        assert_eq!(
            pick(&[
                ("ALL_PROXY", "http://all:1"),
                ("HTTPS_PROXY", "http://https:1"),
                ("HTTP_PROXY", "http://plain:1")
            ]),
            Some(("HTTPS_PROXY", "http://https:1".to_string()))
        );
        assert_eq!(
            pick(&[
                ("https_proxy", "http://lower:1"),
                ("ALL_PROXY", "http://all:1")
            ]),
            Some(("https_proxy", "http://lower:1".to_string()))
        );
        assert_eq!(
            pick(&[("HTTPS_PROXY", "  "), ("ALL_PROXY", "http://all:1")]),
            Some(("ALL_PROXY", "http://all:1".to_string()))
        );
        assert_eq!(
            pick(&[("all_proxy", "http://all:1")]),
            Some(("all_proxy", "http://all:1".to_string()))
        );
        assert_eq!(
            pick(&[
                ("HTTP_PROXY", "http://plain:1"),
                ("http_proxy", "http://plain:1")
            ]),
            None
        );
        assert_eq!(pick(&[]), None);
        assert_eq!(
            pick(&[
                ("HTTPS_PROXY", "http://https:1"),
                ("NO_PROXY", "example.com, .anthropic.com")
            ]),
            None
        );
        assert_eq!(
            pick(&[("HTTPS_PROXY", "http://https:1"), ("no_proxy", "*")]),
            None
        );
        assert_eq!(
            pick(&[
                ("HTTPS_PROXY", "http://https:1"),
                ("NO_PROXY", "other.example"),
                ("no_proxy", "*")
            ]),
            Some(("HTTPS_PROXY", "http://https:1".to_string())),
            "NO_PROXY wins over no_proxy"
        );
    }

    #[test]
    fn matches_no_proxy_entries() {
        for (list, host, matches) in [
            ("*", "api.anthropic.com", true),
            ("api.anthropic.com", "api.anthropic.com", true),
            ("API.Anthropic.COM", "api.anthropic.com", true),
            ("anthropic.com", "api.anthropic.com", true),
            (".anthropic.com", "api.anthropic.com", true),
            ("anthropic.com:443", "api.anthropic.com", true),
            (" foo , anthropic.com ", "api.anthropic.com", true),
            ("thropic.com", "api.anthropic.com", false),
            ("api.anthropic.com.evil", "api.anthropic.com", false),
            ("10.0.0.0/8", "10.1.2.3", false),
            ("10.1.2.3", "10.1.2.3", true),
            ("[2001:db8::1]:443", "[2001:db8::1]", true),
            ("", "api.anthropic.com", false),
            (",,", "api.anthropic.com", false),
        ] {
            assert_eq!(no_proxy(list, host), matches, "{list:?} for {host}");
        }
    }

    #[test]
    fn refuses_proxies_that_arent_connect_tunnels() {
        let error = |env: &[(&str, &str)]| connector(env).connect(API).err().unwrap();
        let fix = "use an http:// or https:// proxy, or add api.anthropic.com to NO_PROXY";
        assert_eq!(
            error(&[("HTTPS_PROXY", "socks5://127.0.0.1:1080")]),
            Error::from(
                Diagnostic::error(
                    "api/proxy",
                    "HTTPS_PROXY uses socks5, and Escadre sends the API key only through an http:// or https:// proxy tunnel"
                )
                .with_fix(fix)
            )
        );
        assert_eq!(
            error(&[("ALL_PROXY", "SOCKS5H://proxy:1080")]),
            Error::from(
                Diagnostic::error(
                    "api/proxy",
                    "ALL_PROXY uses socks5h, and Escadre sends the API key only through an http:// or https:// proxy tunnel"
                )
                .with_fix(fix)
            )
        );
        for unreadable in ["ftp://proxy:21", "http://[::1", "://"] {
            assert_eq!(
                error(&[("HTTPS_PROXY", unreadable)]),
                Error::from(
                    Diagnostic::error(
                        "api/proxy",
                        "HTTPS_PROXY isn't a proxy URL Escadre can read"
                    )
                    .with_fix(fix)
                ),
                "{unreadable}"
            );
        }
        let tunnel = connector(&[("HTTPS_PROXY", "http://user:secret@proxy.corp:3128")])
            .connect(API)
            .unwrap();
        assert_eq!(
            tunnel.proxy().as_deref(),
            Some("http://***@proxy.corp:3128")
        );
        let bare = connector(&[("HTTPS_PROXY", "proxy.corp:3128")])
            .connect(API)
            .unwrap();
        assert_eq!(bare.proxy().as_deref(), Some("proxy.corp:3128"));
    }

    #[test]
    fn masks_the_userinfo_of_proxy_urls() {
        assert_eq!(
            mask_userinfo("http://user:pw@proxy.corp:3128"),
            "http://***@proxy.corp:3128"
        );
        assert_eq!(
            mask_userinfo("https://a@b@proxy/x@y"),
            "https://***@proxy/x@y"
        );
        assert_eq!(mask_userinfo("user:pw@proxy:3128"), "***@proxy:3128");
        assert_eq!(
            mask_userinfo("http://proxy.corp:3128"),
            "http://proxy.corp:3128"
        );
    }

    #[test]
    fn reaches_only_loopback_while_tests_ask_for_it() {
        let c = connector(&[("ESCADRE_TEST_LOOPBACK_ONLY", "1")]);
        assert_eq!(
            c.connect(API).err(),
            Some(Error::Message(
                "ESCADRE_TEST_LOOPBACK_ONLY is set, so only 127.0.0.1 and [::1] are reachable"
                    .into()
            ))
        );
        assert!(c.connect("https://127.0.0.1:8443").is_ok());
        assert!(c.connect("http://[::1]:9").is_ok());
        assert!(
            connector(&[("ESCADRE_TEST_LOOPBACK_ONLY", "")])
                .connect(API)
                .is_ok()
        );
    }

    /// Answers one request with `reply` and returns what it received, headers and body.
    fn answer_once(reply: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut stream = stream;
            stream.write_all(reply.as_bytes()).unwrap();
            head + &String::from_utf8(body).unwrap()
        });
        (url, server)
    }

    #[test]
    fn sends_requests_and_returns_every_status() {
        let (url, server) = answer_once(
            "HTTP/1.1 409 Conflict\r\ncontent-length: 2\r\nconnection: close\r\nX-Request-Id: req_1\r\n\r\n{}",
        );
        let client = connector(&[("HTTP_PROXY", "http://127.0.0.1:1")])
            .connect(&url)
            .unwrap();
        let response = client
            .exchange(
                Method::Post,
                &format!("{url}/v1/agents"),
                &[
                    ("content-type".into(), "application/json".into()),
                    ("authorization".into(), "Bearer sk-canary".into()),
                ],
                b"{\"a\":1}",
            )
            .unwrap();
        assert_eq!(response.status, 409);
        assert_eq!(response.body, b"{}");
        assert_eq!(response.header("x-request-id"), Some("req_1"));
        // Failures name the header, never the request: it holds the key.
        let received = server.join().unwrap();
        let first = received.lines().next().unwrap_or_default();
        assert_eq!(first, "POST /v1/agents HTTP/1.1");
        let lower = received.to_ascii_lowercase();
        for line in [
            "content-type: application/json\r\n",
            "authorization: bearer sk-canary\r\n",
            "content-length: 7\r\n",
            &format!("user-agent: escadre/{}\r\n", env!("CARGO_PKG_VERSION")),
        ] {
            let name = line.split(':').next().unwrap_or_default();
            assert!(lower.contains(line), "{name} isn't as sent");
        }
        assert!(
            received.ends_with("\r\n\r\n{\"a\":1}"),
            "the body isn't as sent"
        );
    }

    #[test]
    fn returns_a_redirect_instead_of_following_it() {
        let (url, server) = answer_once(
            "HTTP/1.1 307 Temporary Redirect\r\nlocation: http://127.0.0.1:1/elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        );
        let client = connector(&[]).connect(&url).unwrap();
        let response = client
            .exchange(Method::Get, &format!("{url}/v1/agents"), &[], b"")
            .unwrap();
        assert_eq!(response.status, 307);
        assert!(
            server
                .join()
                .unwrap()
                .starts_with("GET /v1/agents HTTP/1.1\r\n")
        );
    }

    #[test]
    fn sends_nothing_in_clear_text_for_an_https_base_url() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        let client = connector(&[])
            .connect(&format!("https://{address}"))
            .unwrap();
        let sent = client.exchange(
            Method::Get,
            &format!("http://{address}/v1/agents"),
            &[("authorization".into(), "Bearer sk-canary".into())],
            b"",
        );
        // Refused before any connection, not refused by the closed port.
        assert!(
            sent.is_err_and(|e| e.starts_with("configured for https only")),
            "an https account sends nothing over http"
        );
    }

    #[test]
    fn names_the_proxy_it_couldnt_reach_without_its_userinfo() {
        use std::sync::Arc;

        use escadre_core::{AccountTransport, ApiAuth, ApiService, ThreadSleeper};
        use escadre_provider::Secret;
        use escadre_provider::http::{HttpRequest, HttpTransport};

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        let proxy = format!("http://user:pw-canary-7a1c@{address}");
        let base = "https://127.0.0.1:9";
        let client = connector(&[("HTTPS_PROXY", &proxy), ("ESCADRE_TEST_LOOPBACK_ONLY", "1")])
            .connect(base)
            .unwrap();
        let service = ApiService {
            provider: "cloud",
            base_url: "https://api.cloud.test",
            base_url_env: "ESCADRE_CLOUD_BASE_URL",
            key_env: "CLOUD_API_KEY",
            auth: ApiAuth::Bearer,
        };
        let transport = AccountTransport::new(
            service,
            base.into(),
            Secret::new("sk-canary".into()),
            client,
            Arc::new(ThreadSleeper),
        );
        let list = HttpRequest {
            method: Method::Get,
            path: "/v1/agents".into(),
            query: vec![],
            headers: vec![],
            body: vec![],
        };
        let d = transport.send(&list).unwrap_err().into_diagnostic("x");
        let shown = format!("{d:?}");
        assert!(!shown.contains("pw-canary") && !shown.contains("sk-canary"));
        assert_eq!(d.code, "api/unreachable");
        let place = format!("can't reach {base} through proxy http://***@{address}: ");
        assert!(d.message.starts_with(&place), "{}", d.message);
    }

    #[test]
    fn fails_when_nothing_answers() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let client = connector(&[]).connect(&url).unwrap();
        assert!(
            client
                .exchange(Method::Get, &format!("{url}/v1/agents"), &[], b"")
                .is_err()
        );
    }
}
