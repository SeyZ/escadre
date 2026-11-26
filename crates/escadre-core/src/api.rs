//! API services and accounts (M6 spec §3.1, §4.2): where a built-in API provider's key goes.
//! Only `crates/escadre` registers services, for built-in providers only, so no plugin can choose
//! the URL a key is sent to or which variable is sent.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport, Method, is_forwardable};
use escadre_provider::{Account, Diagnostic, Error, FileSystem, ProviderContext, Result, Secret};

use crate::resolve::{ProviderResolver, ResolvedAgent};
use crate::shown::{self, Kind};
use crate::state::State;
use crate::targets::ResolvedTarget;

/// How the key is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiAuth {
    /// `authorization: Bearer <key>`.
    Bearer,
}

/// One built-in provider's API: its default base URL, the variable that overrides it, its
/// default key variable, how the key is sent and the only paths it's sent to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiService {
    /// `claude-managed-agents`.
    pub provider: &'static str,
    /// `https://api.anthropic.com`.
    pub base_url: &'static str,
    /// `ESCADRE_ANTHROPIC_BASE_URL`.
    pub base_url_env: &'static str,
    /// `ANTHROPIC_API_KEY`: the default account's key.
    pub key_env: &'static str,
    pub auth: ApiAuth,
    /// `/v1/agents` and `/v1/skills`: a request goes to one of them or under it, or nowhere.
    pub routes: &'static [&'static str],
}

impl ApiService {
    /// Whether `path` is one of the service's routes or under one: `/v1/agents` and
    /// `/v1/agents/<id>`, never `/v1/agentsx`.
    pub fn serves(&self, path: &str) -> bool {
        self.routes.iter().any(|route| {
            path.strip_prefix(route)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }
}

/// The API services a command knows, in registration order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    services: Vec<ApiService>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// Makes `service.provider` an API provider. A later registration for the same provider
    /// replaces the earlier one.
    pub fn register_api(&mut self, service: ApiService) {
        self.services.retain(|s| s.provider != service.provider);
        self.services.push(service);
    }

    /// The service of `provider`, when it's an API provider.
    pub fn service(&self, provider: &str) -> Option<ApiService> {
        self.services
            .iter()
            .find(|s| s.provider == provider)
            .copied()
    }

    pub fn services(&self) -> &[ApiService] {
        &self.services
    }
}

/// One HTTP exchange through the CLI's client (M6 spec §3.5).
pub trait ApiClient: Send + Sync {
    /// Sends one request to `url` with exactly these headers. `Err` holds the transport error
    /// (DNS, connect, TLS, timeout, a proxy refusing the tunnel) when no response came back.
    fn exchange(
        &self,
        method: Method,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> std::result::Result<HttpResponse, String>;
    /// The proxy requests go through, its userinfo written `***`; `None` without one.
    fn proxy(&self) -> Option<String> {
        None
    }
}

/// Builds the client of one account from its base URL: `api/proxy` when the environment names
/// a proxy Escadre won't use.
pub trait Connector: Send + Sync {
    fn connect(&self, base_url: &str) -> Result<Box<dyn ApiClient>>;
}

/// Waits before a retry. Tests record the waits instead of sleeping.
pub trait Sleeper: Send + Sync {
    fn sleep(&self, seconds: u64);
}

/// Sleeps for real.
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, seconds: u64) {
        std::thread::sleep(Duration::from_secs(seconds));
    }
}

/// The base URL of `service` (M6 spec §3.1): its override variable from this process's
/// environment (never `.env`), trimmed, without a trailing `/`, when it's set and non-empty;
/// otherwise the service's default. `api/base-url` unless it's `https://<host>[:port][/path]`,
/// or `http://` on `127.0.0.1` or `[::1]`, without a user, query or fragment.
pub fn base_url(
    service: &ApiService,
    env: &BTreeMap<String, String>,
) -> std::result::Result<String, Box<Diagnostic>> {
    let written = env
        .get(service.base_url_env)
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .unwrap_or(service.base_url);
    let url = written.trim_end_matches('/');
    if valid_base_url(url) {
        return Ok(url.to_string());
    }
    Err(Box::new(
        Diagnostic::error(
            "api/base-url",
            format!(
                "{} should be an https:// URL, or http:// on 127.0.0.1 or [::1], without a user, query or fragment",
                service.base_url_env
            ),
        )
        .with_fix("fix it, or unset it"),
    ))
}

fn valid_base_url(url: &str) -> bool {
    if url.contains(['?', '#']) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let (https, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        (None, None) => return false,
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    // `[ip]` or a name, then `:port` or nothing.
    let split = match authority.strip_prefix('[') {
        Some(inner) => inner.find(']').map(|end| end + 2),
        None => Some(authority.find(':').unwrap_or(authority.len())),
    };
    let Some(split) = split else {
        return false;
    };
    let (host, port) = authority.split_at(split);
    let port_ok = match port.strip_prefix(':') {
        None => port.is_empty(),
        Some(digits) => {
            !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits.parse::<u16>().is_ok_and(|p| p >= 1)
        }
    };
    let host_ok = match (
        https,
        host.strip_prefix('[').and_then(|h| h.strip_suffix(']')),
    ) {
        (false, _) => host == "127.0.0.1" || host == "[::1]",
        (true, Some(ip)) => {
            !ip.is_empty()
                && ip
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        }
        (true, None) => {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        }
    };
    port_ok && host_ok
}

/// `value` percent-encoded, keeping only RFC 3986 unreserved characters.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The base URL, the path, then the query, keys in the order given.
pub fn request_url(base_url: &str, path: &str, query: &[(String, String)]) -> String {
    let mut url = format!("{base_url}{path}");
    for (i, (key, value)) in query.iter().enumerate() {
        url.push(if i == 0 { '?' } else { '&' });
        url.push_str(&encode(key));
        url.push('=');
        url.push_str(&encode(value));
    }
    url
}

/// The seconds a `429` asks to wait: an integer from 0 to 10, else `None` (M6 spec §3.4).
fn retry_after(response: &HttpResponse) -> Option<u64> {
    let value = response.header("retry-after")?.trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok().filter(|s| *s <= 10)
}

/// What the core gives an API placement (M6 spec §3.4): a transport bound to one account. It
/// checks each request, builds its URL, adds the key, sends it through the account's client and
/// retries what the API says to retry. Nothing about a request is ever printed.
pub struct AccountTransport {
    service: ApiService,
    base_url: String,
    key: Secret,
    client: Box<dyn ApiClient>,
    sleeper: Arc<dyn Sleeper>,
    /// Sends `GET`s only: a command that only reads (M7 `doctor`, DECISIONS 73 R11).
    get_only: bool,
}

impl AccountTransport {
    pub fn new(
        service: ApiService,
        base_url: String,
        key: Secret,
        client: Box<dyn ApiClient>,
        sleeper: Arc<dyn Sleeper>,
    ) -> AccountTransport {
        AccountTransport {
            service,
            base_url,
            key,
            client,
            sleeper,
            get_only: false,
        }
    }

    /// The transport, refusing every request but a `GET` before it's sent.
    pub fn get_only(mut self) -> AccountTransport {
        self.get_only = true;
        self
    }

    fn unreachable(&self, error: &str) -> Diagnostic {
        unreachable(
            &self.service,
            &self.base_url,
            self.client.proxy().as_deref(),
            error,
        )
    }
}

/// `api/unreachable`: no response came back from `base_url`, reached through `proxy` (its
/// userinfo already written `***`) when there is one.
fn unreachable(
    service: &ApiService,
    base_url: &str,
    proxy: Option<&str>,
    error: &str,
) -> Diagnostic {
    let through = proxy
        .map(|proxy| format!(" through proxy {proxy}"))
        .unwrap_or_default();
    Diagnostic::error(
        "api/unreachable",
        format!("can't reach {base_url}{through}: {error}"),
    )
    .with_fix(format!(
        "check your network connection, and {} if you set it",
        service.base_url_env
    ))
}

impl HttpTransport for AccountTransport {
    /// `529` is retried twice, after 1 then 2 seconds; `429` twice at most, only with a
    /// `retry-after` of 0 to 10 seconds, after that many seconds.
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse> {
        if self.get_only && request.method != Method::Get {
            return Err(Diagnostic::error(
                "provider/bad-request",
                format!(
                    "{} sent a {} request, and this command only reads",
                    self.service.provider,
                    request.method.as_str()
                ),
            )
            .into());
        }
        if !is_forwardable(request) || !self.service.serves(&request.path) {
            return Err(Diagnostic::error(
                "provider/bad-request",
                format!(
                    "{} sent a request Escadre won't forward",
                    self.service.provider
                ),
            )
            .into());
        }
        let url = request_url(&self.base_url, &request.path, &request.query);
        let auth = match self.service.auth {
            ApiAuth::Bearer => format!("Bearer {}", self.key.expose()),
        };
        let mut headers = request.headers.clone();
        headers.push(("authorization".into(), auth));
        let (mut overloaded, mut limited) = (0, 0);
        loop {
            let response = self
                .client
                .exchange(request.method, &url, &headers, &request.body)
                .map_err(|error| self.unreachable(&error))?;
            let wait = match response.status {
                529 if overloaded < 2 => {
                    overloaded += 1;
                    overloaded
                }
                429 if limited < 2 => match retry_after(&response) {
                    Some(seconds) => {
                        limited += 1;
                        seconds
                    }
                    None => return Ok(response),
                },
                _ => return Ok(response),
            };
            self.sleeper.sleep(wait);
        }
    }
}

/// The state key of a resource in an account: `api://<key variable>/<provider id>`.
pub fn account_id(key_var: &str, id: &str) -> String {
    format!("api://{key_var}/{id}")
}

/// The provider id inside the located id of a resource in the account whose key is in `key_var`.
pub fn id_in_account<'a>(key_var: &str, located: &'a str) -> &'a str {
    located
        .strip_prefix("api://")
        .and_then(|rest| rest.strip_prefix(key_var))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(located)
}

/// A connector's refusal to build an account's client: a message is `api/unreachable` (nothing can
/// be sent there), anything else, `api/proxy` included, is kept as it is.
fn refused(service: &ApiService, base_url: &str, error: Error) -> Error {
    match error {
        Error::Message(why) => unreachable(service, base_url, None, &why).into(),
        error => error,
    }
}

/// An account's file system: there is none (M6 spec §3.1).
struct NoFs {
    provider: &'static str,
}

impl NoFs {
    fn none<T>(&self) -> Result<T> {
        Err(Error::Message(format!(
            "{} has no file system",
            self.provider
        )))
    }
}

impl FileSystem for NoFs {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        self.none()
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        self.none()
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        self.none()
    }
    fn write_private(&self, _path: &str, _content: &str) -> Result<()> {
        self.none()
    }
    fn exists(&self, _path: &str) -> Result<bool> {
        self.none()
    }
    fn list_dir(&self, _path: &str) -> Result<Option<Vec<String>>> {
        self.none()
    }
}

/// An account a command may reach: an API provider's service and the variable holding its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountUse {
    pub service: ApiService,
    pub key_var: String,
    /// The target that names it first (config, then state); `None` for a default account.
    pub target: Option<String>,
}

/// The account an agent of `service` on `target` is in (M6 spec §3.1): the variable holding its
/// key, its target's `api_key`, else the service's default, and the target naming that variable
/// (`None` for the default account).
pub(crate) fn agent_account<'a>(
    service: &ApiService,
    target: Option<&'a ResolvedTarget>,
) -> (String, Option<&'a str>) {
    match target.and_then(|t| Some((t.api_key.as_ref()?, t.name.as_str()))) {
        Some((key_var, name)) => (key_var.clone(), Some(name)),
        None => (service.key_env.to_string(), None),
    }
}

/// Every account a command may reach: those of `agents` on API providers (config order), then
/// those `state` records, each once.
pub fn accounts_in_use(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
) -> Vec<AccountUse> {
    let mut found: Vec<AccountUse> = Vec::new();
    let mut add = |service: ApiService, key_var: String, target: Option<String>| {
        let known = found
            .iter()
            .any(|a| a.service.provider == service.provider && a.key_var == key_var);
        if !known {
            found.push(AccountUse {
                service,
                key_var,
                target,
            });
        }
    };
    for agent in agents {
        let Some(service) = providers.api_service(&agent.spec.provider) else {
            continue;
        };
        let (key_var, target) = agent_account(&service, agent.target.as_ref());
        add(service, key_var, target.map(str::to_string));
    }
    for (provider, key_var, target) in state.accounts() {
        if let Some(service) = providers.api_service(&provider) {
            add(service, key_var, target);
        }
    }
    found
}

/// One account and what a command made of it so far.
struct Slot {
    account: AccountUse,
    base_url: std::result::Result<String, Box<Diagnostic>>,
    fs: NoFs,
    /// Built on first use with the key, then reused.
    transport: OnceLock<Result<AccountTransport>>,
}

/// Every account a command may reach (M6 spec §3.1). Each gets one transport per command, built
/// the first time it's used with its key, and reused.
pub struct Accounts {
    slots: Vec<Slot>,
    connector: Arc<dyn Connector>,
    sleeper: Arc<dyn Sleeper>,
    /// Resolved keys, by variable. Never printed.
    keys: Mutex<BTreeMap<String, Secret>>,
    /// Every transport sends `GET`s only.
    get_only: bool,
}

impl Accounts {
    /// `env` is this process's environment: base URL overrides come from it only, never `.env`.
    pub fn new(
        accounts: Vec<AccountUse>,
        env: &BTreeMap<String, String>,
        connector: Arc<dyn Connector>,
        sleeper: Arc<dyn Sleeper>,
    ) -> Accounts {
        Accounts {
            slots: accounts
                .into_iter()
                .map(|account| Slot {
                    base_url: base_url(&account.service, env),
                    fs: NoFs {
                        provider: account.service.provider,
                    },
                    account,
                    transport: OnceLock::new(),
                })
                .collect(),
            connector,
            sleeper,
            keys: Mutex::new(BTreeMap::new()),
            get_only: false,
        }
    }

    /// The accounts of a command that only reads, like `doctor` (M7 spec §9.1):
    /// every transport refuses a request that isn't a `GET` before sending it (DECISIONS 73, R11).
    pub fn get_only(mut self) -> Accounts {
        self.get_only = true;
        self
    }

    /// No account: every API placement is unknown.
    pub fn none() -> Accounts {
        struct Nowhere;
        impl Connector for Nowhere {
            fn connect(&self, _base_url: &str) -> Result<Box<dyn ApiClient>> {
                Err(Error::Message("no API client here".into()))
            }
        }
        Accounts::new(
            Vec::new(),
            &BTreeMap::new(),
            Arc::new(Nowhere),
            Arc::new(ThreadSleeper),
        )
    }

    /// The accounts, in the order they were given.
    pub fn uses(&self) -> Vec<&AccountUse> {
        self.slots.iter().map(|s| &s.account).collect()
    }

    /// Keeps the keys among `values` (variable to value) that accounts use.
    pub fn add_keys(&self, values: &BTreeMap<String, String>) {
        let mut keys = self.keys.lock().unwrap_or_else(|p| p.into_inner());
        for slot in &self.slots {
            if let Some(value) = values.get(&slot.account.key_var) {
                keys.insert(slot.account.key_var.clone(), Secret::new(value.clone()));
            }
        }
    }

    /// The context of `provider`'s account whose key is in `key_var`: a file system that fails
    /// every call, an empty home and environment, and, once the key is known, `env_present`
    /// holding its variable and `http` the account's transport. Without the key `http` is `None`.
    /// Its `system_root` is `/`: `HostPool` sets this machine's.
    pub fn context(&self, provider: &str, key_var: &str) -> Result<ProviderContext<'_>> {
        let slot = self
            .slots
            .iter()
            .find(|s| s.account.service.provider == provider && s.account.key_var == key_var)
            .ok_or_else(|| {
                // A key no account has comes from a state record the config lost (DECISIONS 154).
                Error::Message(format!(
                    "{} isn't a known {} account",
                    shown::name(Kind::Account, key_var),
                    shown::provider(provider)
                ))
            })?;
        let base_url = slot.base_url.clone().map_err(|d| Error::from(*d))?;
        let key = self
            .keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key_var)
            .cloned();
        let http: Option<&dyn HttpTransport> = match key {
            None => None,
            Some(key) => {
                let transport = slot.transport.get_or_init(|| {
                    let client = self
                        .connector
                        .connect(&base_url)
                        .map_err(|error| refused(&slot.account.service, &base_url, error))?;
                    let transport = AccountTransport::new(
                        slot.account.service,
                        base_url.clone(),
                        key,
                        client,
                        self.sleeper.clone(),
                    );
                    Ok(if self.get_only {
                        transport.get_only()
                    } else {
                        transport
                    })
                });
                Some(transport.as_ref().map_err(Clone::clone)?)
            }
        };
        Ok(ProviderContext {
            fs: &slot.fs,
            home: String::new(),
            env: BTreeMap::new(),
            env_present: http.map(|_| key_var.to_string()).into_iter().collect(),
            http,
            account: Some(Account {
                target: slot.account.target.clone(),
                key_var: key_var.to_string(),
                base_url,
            }),
            system_root: "/".into(),
            state: None,
        })
    }
}
