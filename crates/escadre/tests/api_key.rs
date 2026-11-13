//! The API key never shows, and no proxy sees a request in clear (M6 spec §0, §3.4 to §3.7,
//! §10).

mod common;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use common::Fleet;
use common::sweep::{Canaries, Outcome, assert_no_canary, errors};
use escadre_claude_managed_agents::testing::{FakeAccount, FakeServer, call_line, serve};
use escadre_provider::http::Method;
use tempfile::TempDir;

/// §10's canary key, and a token no command uses: obviously fake.
const KEY: &str = "sk-ant-canary-5e1b7c";
const AUTH_TOKEN: &str = "sk-ant-token-canary-3d4e5f";
/// No output, file or `ssh` log may show either, whatever variable holds the key.
const CANARIES: Canaries = Canaries {
    values: &[("the key", KEY), ("ANTHROPIC_AUTH_TOKEN", AUTH_TOKEN)],
    through_dotenv: false,
};
/// A proxy's password, obviously fake, and its `user:password` as `Proxy-Authorization` sends it.
const PASSWORD: &str = "pw-canary-7a1c";
const PROXY_CREDENTIALS: &str = "ZXNjYWRyZTpwdy1jYW5hcnktN2ExYw==";
/// The key and the proxy's password: no output of the proxy tests may show either.
const WITH_PASSWORD: Canaries = Canaries {
    values: &[("the key", KEY), ("the proxy password", PASSWORD)],
    through_dotenv: false,
};

const ROLE: &str = "You research questions and cite your sources.\n";
const SKILL_MD: &str = "---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n\nLink every claim to the page it comes from.\n";
const TOOLS: &str = "tools:\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n";
/// A `claude-code` agent on `ops-1.internal`, reached through the fake `ssh`.
const REVIEWER: &str = "  reviewer:\n    provider: claude-code\n    on: ops\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n";
/// An agent of the `echo` plugin.
const ECHO: &str = "  echo:\n    provider: echo\n    role: ./reviewer.md\n";

/// §9's agent, `on` a target when one is given.
fn researcher(on: Option<&str>) -> String {
    let on = on.map(|t| format!("    on: {t}\n")).unwrap_or_default();
    format!(
        "  researcher:\n    provider: claude-managed-agents\n{on}    model: claude-opus-5-5\n    role: ./roles/researcher.md\n    skills: [./skills/cite-sources]\n    tools: [docs]\n    rights:\n      allow: [files.read, web.search, docs.search]\n      ask: [web.fetch]\n      deny: [shell, files.write]\n"
    )
}

/// `escadre.yaml` with the `ops` target, `targets`, §9's `docs` tool and `agents`.
fn config(targets: &str, agents: &[&str]) -> String {
    format!(
        "targets:\n  ops:\n    hosts: [ops-1.internal]\n{targets}{TOOLS}agents:\n{}",
        agents.concat()
    )
}

/// A project with `config`, §9's role and skill, and the fake `ssh`.
fn managed(config: &str) -> Fleet {
    let f = Fleet::new(config);
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/researcher.md"), ROLE).unwrap();
    std::fs::create_dir_all(f.project.path("skills/cite-sources")).unwrap();
    std::fs::write(f.project.path("skills/cite-sources/SKILL.md"), SKILL_MD).unwrap();
    f
}

/// The `echo` plugin. It holds the key, here from `<dir>/key` as a plugin that declares the
/// variable would, and says it wherever it can: on stderr as it starts, renders and removes, in
/// a `check` warning, and in the error of the next call to a method once `<dir>/fail-<method>`
/// exists. It keeps its one resource as `<dir>/note`.
fn echo_plugin(dir: &Path) -> String {
    r#"#!/bin/sh
dir='@DIR@'
key=$(cat "$dir/key")
echo "echo starts holding $key" >&2
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  method=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":[0-9]*,"method":"\([A-Za-z]*\)".*/\1/p')
  if [ -e "$dir/fail-$method" ]; then
    rm -f "$dir/fail-$method"
    printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"echo cannot %s with %s"}}\n' "$id" "$method" "$key"
    continue
  fi
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"echo","protocol":1}' ;;
    *'"method":"check"'*) r="{\"diagnostics\":[{\"severity\":\"warning\",\"code\":\"echo/key\",\"message\":\"echo checks with $key\"}]}" ;;
    *'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"render"'*)
      echo "echo renders with $key" >&2
      r='{"resources":[{"id":"mem:/echo/note","label":"note","content":"hello\n"}]}' ;;
    *'"method":"read"'*)
      if [ -e "$dir/note" ]; then r='{"content":"hello\n"}'; else r='{"content":null}'; fi ;;
    *'"method":"write"'*) : > "$dir/note"; r='{}' ;;
    *'"method":"remove"'*) rm -f "$dir/note"; echo "echo removes with $key" >&2; r='{}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#
    .replace("@DIR@", &dir.display().to_string())
}

/// One pass of the canary sweep: a project with §9's agent, the `ssh` agent and the plugin's,
/// the fake server, and the key in `var`, from the environment or only from `.env`.
struct Sweep {
    f: Fleet,
    server: FakeServer,
    plugin: TempDir,
    var: &'static str,
    dotenv: bool,
    /// Everything the commands printed so far.
    shown: RefCell<String>,
}

impl Sweep {
    fn new(config: &str, var: &'static str, dotenv: bool) -> Sweep {
        let f = managed(config);
        let plugin = TempDir::new().unwrap();
        std::fs::write(plugin.path().join("key"), KEY).unwrap();
        f.install("escadre-provider-echo", &echo_plugin(plugin.path()));
        if dotenv {
            std::fs::write(f.project.path(".env"), format!("{var}={KEY}\n")).unwrap();
        }
        Sweep {
            f,
            server: serve(FakeAccount::new()),
            plugin,
            var,
            dotenv,
            shown: RefCell::new(String::new()),
        }
    }

    /// `escadre <args>` reaching the fake server, with the key and `ANTHROPIC_AUTH_TOKEN`. It
    /// must exit with `code`; its stdout and stderr show no canary, and with `--json` it prints
    /// one document and nothing on stderr.
    fn run(&self, args: &[&str], code: i32) -> Outcome {
        let mut cmd = self.f.escadre();
        cmd.env("ESCADRE_ANTHROPIC_BASE_URL", self.server.url())
            .env("ANTHROPIC_AUTH_TOKEN", AUTH_TOKEN);
        if !self.dotenv {
            cmd.env(self.var, KEY);
        }
        let outcome = CANARIES.check(&mut cmd, args);
        assert_eq!(outcome.0, Some(code), "{args:?}: {}", outcome.2);
        let mut shown = self.shown.borrow_mut();
        shown.push_str(&outcome.1);
        shown.push_str(&outcome.2);
        outcome
    }

    /// What the key shows as: its variable's placeholder.
    fn masked(&self) -> String {
        format!("${{{}}}", self.var)
    }

    /// The errors of `args`, run with `--json`, which must fail.
    fn errors(&self, args: &[&str]) -> Vec<String> {
        let (_, stdout, _) = self.run(args, 1);
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        errors(&document).into_iter().map(str::to_string).collect()
    }

    /// The next call to `method` the plugin gets fails, with the key in its error.
    fn fail_next(&self, method: &str) {
        std::fs::write(self.plugin.path().join(format!("fail-{method}")), "").unwrap();
    }

    /// Nothing showed the key or `ANTHROPIC_AUTH_TOKEN`, though the commands ran, the plugin said
    /// the key everywhere it could and `ssh` reached its host; no file holds either, `ssh`
    /// started without the key variables, and the account got the key in `authorization` only.
    fn assert_nothing_shows(&self) {
        let shown = self.shown.borrow();
        let masked = self.masked();
        assert!(
            shown.contains("researcher"),
            "{}: the commands ran",
            self.var
        );
        for said in [
            format!("echo starts holding {masked}"),
            format!("echo checks with {masked}"),
            format!("echo renders with {masked}"),
            format!("echo removes with {masked}"),
        ] {
            assert!(shown.contains(&said), "{}: {said}\n{shown}", self.var);
        }
        // State, `args.log` and `env.log` hold no canary, and the logs aren't empty: `ssh`
        // reached `ops-1.internal` with `HOME` in its environment.
        CANARIES.assert_nothing_kept(&self.f, true);
        let names = self.f.ssh_env();
        for name in [self.var, "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
            assert!(!names.iter().any(|n| n == name), "ssh got {name}");
        }
        // Nor does any file the commands or the fake `ssh` wrote, but the `.env` the test wrote.
        let dotenv = self.f.project.path(".env");
        let roots = [
            self.f.project.dir.path(),
            self.f.project.home.path(),
            self.f.root.path(),
        ];
        for file in roots.into_iter().flat_map(files) {
            if file != dotenv {
                let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
                assert_no_canary(CANARIES.values, &file.display().to_string(), &text);
            }
        }
        assert_key_only_in_authorization(&self.server);
    }
}

/// Every file under `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The server was reached, and every request carries the key in one `authorization` header and
/// nowhere else: not in its path, its query, another header or its body.
fn assert_key_only_in_authorization(server: &FakeServer) {
    let requests = server.requests();
    assert!(requests.len() > 10, "the account was reached");
    let bearer = ("authorization".to_string(), format!("Bearer {KEY}"));
    for request in &requests {
        let line = call_line(request);
        let authorizations: Vec<_> = request
            .headers
            .iter()
            .filter(|(name, _)| name == "authorization")
            .collect();
        assert!(authorizations == [&bearer], "{line} carries the key once");
        assert_no_canary(CANARIES.values, &format!("{line} target"), &line);
        let others = request.headers.iter().filter(|(n, _)| n != "authorization");
        for (name, value) in request.query.iter().chain(others) {
            assert_no_canary(CANARIES.values, &format!("{line} {name}"), value);
        }
        assert_no_canary(
            CANARIES.values,
            &format!("{line} body"),
            &String::from_utf8_lossy(&request.body),
        );
    }
}

/// `validate`, `plan`, `drift`, and `apply` twice, the second with nothing to do.
const EVERY_COMMAND: [&[&str]; 7] = [
    &["validate"],
    &["plan"],
    &["plan", "--json"],
    &["apply", "--yes"],
    &["apply", "--yes", "--json"],
    &["drift"],
    &["drift", "--json"],
];

/// A `401`, then a `500` whose message echoes the key in text and in `--json`, met by `read`
/// (`plan` or `drift`); a plugin error holding the key in `validate`, before any value is
/// resolved, so only what the plugin says is masked with it, then in `plan`; and a failed archive
/// whose message echoes the key, met by `remove` (`destroy`): each command fails and shows it
/// masked.
fn fail_every_way(s: &Sweep, read: &str, remove: &str) {
    let masked = s.masked();
    s.server
        .account()
        .fail(Method::Get, "/v1/agents", 401, "invalid key {key}");
    let (_, _, stderr) = s.run(&[read], 1);
    assert!(
        stderr.ends_with(&format!(
            "  ✕ researcher: the Claude API rejected the key in {}\n    → check its value in your environment or .env\n",
            s.var
        )),
        "{stderr}"
    );
    let failed =
        format!("the Claude API answered 500 api_error: can't use {masked} (request req_test500)");
    s.server
        .account()
        .fail(Method::Get, "/v1/agents", 500, "can't use {key}");
    let (_, _, stderr) = s.run(&[read], 1);
    assert!(
        stderr.ends_with(&format!("  ✕ researcher: {failed}\n")),
        "{stderr}"
    );
    s.server
        .account()
        .fail(Method::Get, "/v1/agents", 500, "can't use {key}");
    assert_eq!(s.errors(&[read, "--json"]), [failed]);
    for (method, args) in [
        ("check", "validate"),
        ("render", "validate"),
        ("inspect", "plan"),
    ] {
        s.fail_next(method);
        let (_, _, stderr) = s.run(&[args], 1);
        assert!(
            stderr.contains(&format!("\n  ✕ echo: echo cannot {method} with {masked}")),
            "{args}: {stderr}"
        );
    }
    s.server.account().fail(
        Method::Post,
        "/v1/agents/agent_test0001/archive",
        500,
        "the archive failed for {key}",
    );
    assert_eq!(
        s.errors(&[remove, "--yes", "--json"]),
        [format!(
            "the Claude API answered 500 api_error: the archive failed for {masked} (request req_test500)"
        )]
    );
}

/// The key in the environment, only in `.env`, then through a target's `api_key` (M6 spec
/// §10's canary), with an agent on the fake `ssh` and a plugin that echoes the key.
#[test]
fn never_shows_the_api_key() {
    let prod = "  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\n";
    for (var, dotenv, targets, on) in [
        ("ANTHROPIC_API_KEY", false, "", None),
        ("ANTHROPIC_API_KEY", true, "", None),
        ("PROD_ANTHROPIC_API_KEY", false, prod, Some("prod")),
    ] {
        let s = Sweep::new(
            &config(targets, &[&researcher(on), REVIEWER, ECHO]),
            var,
            dotenv,
        );
        for args in EVERY_COMMAND {
            s.run(args, 0);
        }
        fail_every_way(&s, "plan", "destroy");
        s.run(&["destroy", "--yes"], 0);
        s.run(&["destroy", "--yes", "--json"], 0);
        s.assert_nothing_shows();
    }
}

/// The key of an account only state names, once `escadre.yaml` lost the agent and its target:
/// every command that reaches the account, and the plugin, show it masked until the agent is
/// gone.
#[test]
fn never_shows_a_key_only_state_names() {
    let legacy = "  legacy:\n    api_key: ${LEGACY_ANTHROPIC_API_KEY}\n";
    let s = Sweep::new(
        &config(legacy, &[&researcher(Some("legacy")), REVIEWER, ECHO]),
        "LEGACY_ANTHROPIC_API_KEY",
        false,
    );
    s.run(&["apply", "--yes"], 0);
    s.f.configure(&config("", &[REVIEWER, ECHO]));
    // `apply` would remove the agent: `destroy` does, below.
    for args in EVERY_COMMAND.iter().filter(|args| args[0] != "apply") {
        s.run(args, 0);
    }
    fail_every_way(&s, "drift", "destroy");
    // The last command that needs the key. After it, nothing names the variable: it's no key
    // Escadre knows, and the sweep ends.
    let (_, stdout, _) = s.run(&["destroy", "--yes"], 0);
    assert!(
        stdout.contains("  ✓ researcher  claude-managed-agents  destroyed  on legacy\n"),
        "{stdout}"
    );
    assert_eq!(s.server.account().agents()[0]["archived"], true);
    s.assert_nothing_shows();
}

/// A listener on `127.0.0.1` that keeps what each connection sends it. It answers a `CONNECT`
/// with `200`, then keeps the first TLS record header the client sends through the tunnel and
/// hangs up; any other connection it keeps until 5 bytes have come or the client stops.
struct Sink {
    address: SocketAddr,
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Sink {
    fn new() -> Sink {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (received, stop) = (received.clone(), stop.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Ok(stream) = stream {
                        let bytes = take(stream);
                        received.lock().unwrap().push(bytes);
                    }
                }
            })
        };
        Sink {
            address,
            received,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// Stops listening, then gives what each connection sent, in order.
    fn received(mut self) -> Vec<Vec<u8>> {
        self.finish();
        std::mem::take(&mut *self.received.lock().unwrap())
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept loop up so it sees `stop`.
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.finish();
        }
    }
}

/// What `stream` sends, as `Sink` keeps it.
fn take(mut stream: TcpStream) -> Vec<u8> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut received = Vec::new();
    let mut tunnel = None;
    let mut chunk = [0; 4096];
    loop {
        let head = received
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|end| end + 4);
        if let (None, Some(end)) = (tunnel, head)
            && received.starts_with(b"CONNECT ")
        {
            let _ = stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
            tunnel = Some(end);
        }
        let connect = b"CONNECT ".iter().zip(&received).all(|(a, b)| a == b);
        let done = match tunnel {
            Some(end) => received.len() >= end + 5,
            None => !connect && received.len() >= 5,
        };
        if done {
            return received;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return received,
            Ok(n) => received.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Every proxy variable `ureq` would read by default, pointing at `url`, and a `NO_PROXY` that
/// doesn't match `127.0.0.1`.
fn every_proxy(url: &str) -> [(&'static str, String); 7] {
    [
        ("HTTP_PROXY", url.into()),
        ("http_proxy", url.into()),
        ("HTTPS_PROXY", url.into()),
        ("https_proxy", url.into()),
        ("ALL_PROXY", url.into()),
        ("all_proxy", url.into()),
        ("NO_PROXY", "mcp.example.com".into()),
    ]
}

/// A loopback base URL is never proxied, whatever the CLI's own environment says: `ureq`'s
/// default would tunnel every request, key included, through the sink in clear text.
#[test]
fn sends_nothing_through_a_proxy_from_loopback() {
    let f = managed(&config("", &[&researcher(None), REVIEWER]));
    let server = serve(FakeAccount::new());
    let sink = Sink::new();
    for args in [
        &["validate"][..],
        &["plan"],
        &["apply", "--yes"],
        &["drift"],
        &["destroy", "--yes"],
    ] {
        let mut cmd = f.escadre();
        cmd.env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
            .env("ANTHROPIC_API_KEY", KEY)
            .envs(every_proxy(&sink.url()));
        let (code, _, stderr) = CANARIES.check(&mut cmd, args);
        assert_eq!(code, Some(0), "{args:?}: {stderr}");
    }
    let (agents, skills) = (
        "GET /v1/agents?limit=100",
        "GET /v1/skills?source=custom&limit=100",
    );
    #[rustfmt::skip]
    let expected = [
        agents, skills,
        agents, skills, "POST /v1/skills", "POST /v1/agents",
        agents, skills,
        agents, skills, "POST /v1/agents/agent_test0001/archive", "DELETE /v1/skills/skill_test0001",
    ];
    assert_eq!(
        server.calls(),
        expected,
        "plan, apply, drift and destroy reached the fake server directly"
    );
    let received = sink.received();
    assert!(
        received.is_empty(),
        "the proxy sink got {} connections",
        received.len()
    );
}

/// A project with §9's agent alone, and its account at `https://` on `direct`, a sink that
/// isn't a TLS server: no request ever completes, so each command fails with `api/unreachable`
/// or `api/proxy`.
fn https_account(direct: &Sink) -> (Fleet, String) {
    (
        managed(&config("", &[&researcher(None)])),
        format!("https://{}", direct.address),
    )
}

/// `escadre` reaching `base` with the key and `proxies` in its environment.
fn reaching(f: &Fleet, base: &str, proxies: &[(&str, String)]) -> assert_cmd::Command {
    let mut cmd = f.escadre();
    cmd.env("ESCADRE_ANTHROPIC_BASE_URL", base)
        .env("ANTHROPIC_API_KEY", KEY)
        .envs(proxies.iter().cloned());
    cmd
}

/// `plan`, `apply --yes` and `plan --json`, which each fail on the account with `error`.
/// Returns `plan`'s stderr.
fn fail_on_the_account(cmd: &dyn Fn() -> assert_cmd::Command, error: &str) -> String {
    let fails = |args: &[&str]| {
        let (code, stdout, stderr) = WITH_PASSWORD.check(&mut cmd(), args);
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{args:?}: {stderr}");
        assert!(
            stderr.contains(&format!("  ✕ researcher: {error}")),
            "{args:?}: {stderr}"
        );
        stderr
    };
    let stderr = fails(&["plan"]);
    fails(&["apply", "--yes"]);
    let (code, stdout, _) = WITH_PASSWORD.check(&mut cmd(), &["plan", "--json"]);
    assert_eq!(code, Some(1));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let errors = errors(&document);
    assert!(
        errors.len() == 1 && errors[0].starts_with(error),
        "{errors:?}"
    );
    stderr
}

/// The head of a `CONNECT` the sink got, up to its blank line, and what came after it.
fn split_head(connection: &[u8]) -> (String, &[u8]) {
    let end = connection
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a whole CONNECT head")
        + 4;
    (
        String::from_utf8_lossy(&connection[..end]).into_owned(),
        &connection[end..],
    )
}

/// Holds no part of a request: no key, no `authorization`, no path, no API header.
fn assert_nothing_in_clear(what: &str, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    for clear in [KEY, "bearer", "/v1/", "anthropic-", "x-api-key"] {
        assert!(!text.contains(clear), "{what} holds {clear} in clear");
    }
}

/// An `https://` account behind `HTTPS_PROXY`, through the real binary: the proxy gets a
/// `CONNECT` head with its own credentials and nothing else in clear, then TLS; `HTTP_PROXY` and
/// `ALL_PROXY` see nothing, and the proxy shows with its userinfo as `***` (M6 spec §3.4, §3.5).
#[test]
fn tunnels_through_a_proxy_with_only_the_connect_head_in_clear() {
    let (proxy, direct, http, all) = (Sink::new(), Sink::new(), Sink::new(), Sink::new());
    let (f, base) = https_account(&direct);
    let proxies = [
        (
            "HTTPS_PROXY",
            format!("http://escadre:{PASSWORD}@{}", proxy.address),
        ),
        ("ALL_PROXY", all.url()),
        ("all_proxy", all.url()),
        ("HTTP_PROXY", http.url()),
        ("http_proxy", http.url()),
        ("NO_PROXY", "mcp.example.com, .internal".into()),
    ];
    fail_on_the_account(
        &|| reaching(&f, &base, &proxies),
        &format!(
            "can't reach {base} through proxy http://***@{}: ",
            proxy.address
        ),
    );
    let tunnels = proxy.received();
    assert_eq!(tunnels.len(), 3, "one tunnel per command");
    let target = direct.address;
    for tunnel in &tunnels {
        let (head, rest) = split_head(tunnel);
        let head = head.to_ascii_lowercase();
        assert!(
            head.starts_with(&format!("connect {target} http/1.1\r\nhost: {target}\r\n")),
            "the tunnel goes to the account: {head}"
        );
        let names: Vec<&str> = head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':').map(|(name, _)| name))
            .collect();
        assert_eq!(
            names,
            [
                "host",
                "user-agent",
                "proxy-connection",
                "proxy-authorization"
            ],
            "the CONNECT head holds no other header"
        );
        assert!(
            head.contains(&format!(
                "\r\nproxy-authorization: basic {}\r\n",
                PROXY_CREDENTIALS.to_ascii_lowercase()
            )),
            "the proxy gets its own credentials"
        );
        assert_eq!(rest.first(), Some(&0x16), "TLS starts right after the head");
        assert_nothing_in_clear("the tunnel", tunnel);
    }
    for (name, sink) in [
        ("the account", direct),
        ("HTTP_PROXY", http),
        ("ALL_PROXY", all),
    ] {
        assert_eq!(sink.received().len(), 0, "{name} got a connection");
    }
}

/// `HTTP_PROXY` never carries an `https://` account's requests, and `NO_PROXY` sends them
/// past `HTTPS_PROXY`: either way the binary speaks TLS to the account itself.
#[test]
fn ignores_http_proxy_and_honors_no_proxy_for_an_https_account() {
    for exempt in [false, true] {
        let (proxy, direct) = (Sink::new(), Sink::new());
        let (f, base) = https_account(&direct);
        let proxies = match exempt {
            false => vec![("HTTP_PROXY", proxy.url()), ("http_proxy", proxy.url())],
            true => vec![
                ("HTTPS_PROXY", proxy.url()),
                ("ALL_PROXY", proxy.url()),
                ("no_proxy", "mcp.example.com, 127.0.0.1".into()),
            ],
        };
        fail_on_the_account(
            &|| reaching(&f, &base, &proxies),
            &format!("can't reach {base}: "),
        );
        assert_eq!(proxy.received().len(), 0, "the proxy got a connection");
        let connections = direct.received();
        assert_eq!(connections.len(), 3, "one connection per command");
        for connection in &connections {
            assert_eq!(
                connection.first(),
                Some(&0x16),
                "the client speaks TLS first"
            );
            assert_nothing_in_clear("the account's connection", connection);
        }
    }
}

/// A SOCKS proxy is `api/proxy` before anything connects, and its URL, password included,
/// never shows (M6 spec §3.5).
#[test]
fn refuses_a_socks_proxy_before_connecting() {
    let (proxy, direct) = (Sink::new(), Sink::new());
    let (f, base) = https_account(&direct);
    for (var, value, scheme) in [
        (
            "HTTPS_PROXY",
            format!("socks5://escadre:{PASSWORD}@{}", proxy.address),
            "socks5",
        ),
        (
            "all_proxy",
            format!("SOCKS5H://{}", proxy.address),
            "socks5h",
        ),
    ] {
        let refused = format!(
            "{var} uses {scheme}, and Escadre sends the API key only through an http:// or https:// proxy tunnel"
        );
        let stderr =
            fail_on_the_account(&|| reaching(&f, &base, &[(var, value.clone())]), &refused);
        assert!(
            stderr.ends_with(&format!(
                "  ✕ researcher: {refused}\n    → use an http:// or https:// proxy, or add 127.0.0.1 to NO_PROXY\n"
            )),
            "{stderr}"
        );
    }
    assert!(!f.project.path(".escadre/state.json").exists());
    for (name, sink) in [("the proxy", proxy), ("the account", direct)] {
        assert_eq!(sink.received().len(), 0, "{name} got a connection");
    }
}
