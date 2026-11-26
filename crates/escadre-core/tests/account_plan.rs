//! Agents on API accounts through plan, apply, drift and destroy (M6 spec §3.1 to §3.3, §3.7).

mod common;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use common::{CLOUD, ctx_for, fake, resolver, spec, write_fixture};
use escadre_core::{
    AccountUse, Accounts, AgentAction, ApiClient, ChangeReport, Connector, DriftKind, HostPool,
    Hosts, PlanInputs, ProviderResolver, ResolvedAgent, ResolvedTarget, ResourceAction, Sleeper,
    State, apply_plan_with, compute_plan_with, detect_drift_with, read_state,
};
use escadre_provider::http::{HttpRequest, HttpResponse, Method};
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, ChangeAction, Diagnostic, Error, FileSystem, HostInfo, Provider, ProviderContext,
    Resource, Result, Upload,
};

/// An API provider keeping each agent's role as a document at `/v1/docs/<agent>`. It owns only
/// `cloud://agents/<name>` ids, never their located form, warns once per `untidy` in a role it
/// writes, and has no note for an agent named `mute`. With `scribble`, its `read` first tries to
/// write `/scribbled`, keeps what the file system answered in `scribbled`, and reads on.
#[derive(Default)]
struct Cloud {
    warnings: Mutex<Vec<Diagnostic>>,
    scribble: bool,
    scribbled: Mutex<Vec<String>>,
}

impl Cloud {
    fn scribbling() -> Cloud {
        Cloud {
            scribble: true,
            ..Cloud::default()
        }
    }

    /// What each write `read` tried got, then forgets them.
    fn scribbled(&self) -> Vec<String> {
        std::mem::take(&mut *self.scribbled.lock().unwrap())
    }
}

/// What a read-only file system answers a write `Cloud` tries while it reads (DECISIONS 78, 91).
const REFUSED: &str = "cloud tried to write while reading";

fn doc(id: &str) -> String {
    format!("/v1/docs/{}", id.trim_start_matches("cloud://agents/"))
}

/// The one file `Cloud` uploads with the agent `name`.
fn notes(name: &str) -> Upload {
    Upload {
        path: format!("{name}/notes.md"),
        content: "notes".into(),
    }
}

fn call(ctx: &ProviderContext, method: Method, path: String, body: &str) -> Result<HttpResponse> {
    let http = ctx.http.expect("an account with its key");
    let response = http.send(&HttpRequest {
        method,
        path,
        query: vec![],
        headers: vec![("accept".into(), "text/plain".into())],
        body: body.as_bytes().to_vec(),
    })?;
    match response.status {
        401 => Err(Diagnostic::error(
            "cloud/unauthorized",
            format!(
                "the cloud rejected the key in {}",
                ctx.account.as_ref().unwrap().key_var
            ),
        )
        .into()),
        _ => Ok(response),
    }
}

impl Provider for Cloud {
    fn name(&self) -> &str {
        "cloud"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(vec![Resource {
            id: format!("cloud://agents/{}", agent.name),
            label: format!("agents/{}", agent.name),
            content: agent.role.clone(),
            channel: None,
            uploads: vec![notes(&agent.name)],
        }])
    }
    fn inspect(&self, _agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        call(ctx, Method::Get, "/v1/docs".into(), "")?;
        Ok(vec![])
    }
    fn owns(&self, id: &str) -> bool {
        id.strip_prefix("cloud://agents/")
            .is_some_and(|name| !name.is_empty() && !name.contains('/'))
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        if self.scribble {
            let answer = match ctx.fs.write("/scribbled", "x") {
                Ok(()) => "wrote".to_string(),
                Err(error) => error.to_string(),
            };
            self.scribbled.lock().unwrap().push(answer);
        }
        let response = call(ctx, Method::Get, doc(id), "")?;
        Ok((response.status == 200).then(|| String::from_utf8(response.body).unwrap()))
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        let name = resource.id.trim_start_matches("cloud://agents/");
        assert_eq!(resource.uploads, [notes(name)], "uploads reach write");
        let mut warnings = self.warnings.lock().unwrap();
        for _ in resource.content.matches("untidy") {
            warnings.push(Diagnostic::warning(
                "cloud/cleanup",
                "couldn't delete the old copy",
            ));
        }
        if name == "mute" {
            // As the plugin client reports a `takeWarnings` that fails: an error, for no agent.
            warnings.push(Diagnostic::error(
                "provider/failed",
                "escadre-provider-cloud failed on takeWarnings",
            ));
        }
        drop(warnings);
        call(ctx, Method::Post, doc(&resource.id), &resource.content).map(drop)
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        call(ctx, Method::Delete, doc(id), "").map(drop)
    }
    fn apply_note(
        &self,
        agent: &str,
        action: ChangeAction,
        ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        if agent == "mute" {
            return Err(Error::Message(format!("the cloud has no note for {agent}")));
        }
        let account = ctx.account.as_ref().unwrap();
        Ok((action != ChangeAction::Destroy).then(|| {
            format!(
                "{agent} lives in {} at {}",
                account.key_var, account.base_url
            )
        }))
    }
    fn take_warnings(&self) -> Vec<Diagnostic> {
        std::mem::take(&mut *self.warnings.lock().unwrap())
    }
}

/// Workspaces of documents, reached by key; every exchange logged as `METHOD path (key)`, and
/// every client built counted.
#[derive(Clone, Default)]
struct World {
    /// Key value to workspace name.
    keys: HashMap<String, String>,
    docs: Arc<Mutex<BTreeMap<(String, String), String>>>,
    log: Arc<Mutex<Vec<String>>>,
    connects: Arc<Mutex<usize>>,
}

impl World {
    fn new(keys: &[(&str, &str)]) -> World {
        World {
            keys: keys
                .iter()
                .map(|(k, w)| (k.to_string(), w.to_string()))
                .collect(),
            ..World::default()
        }
    }
    fn log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
    fn connects(&self) -> usize {
        *self.connects.lock().unwrap()
    }
    fn doc(&self, workspace: &str, name: &str) -> Option<String> {
        self.docs
            .lock()
            .unwrap()
            .get(&(workspace.into(), name.into()))
            .cloned()
    }
    fn set(&self, workspace: &str, name: &str, content: &str) {
        self.docs
            .lock()
            .unwrap()
            .insert((workspace.into(), name.into()), content.into());
    }
}

impl ApiClient for World {
    fn exchange(
        &self,
        method: Method,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> std::result::Result<HttpResponse, String> {
        let key = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .and_then(|(_, v)| v.strip_prefix("Bearer "))
            .unwrap_or_default()
            .to_string();
        let path = url.trim_start_matches("http://127.0.0.1:9");
        self.log
            .lock()
            .unwrap()
            .push(format!("{} {path} ({key})", method.as_str()));
        let reply = |status: u16, body: &str| HttpResponse {
            status,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        };
        let Some(workspace) = self.keys.get(&key) else {
            return Ok(reply(401, "unauthorized"));
        };
        let name = path.strip_prefix("/v1/docs/").map(str::to_string);
        let mut docs = self.docs.lock().unwrap();
        Ok(match (method, name) {
            (Method::Get, None) => reply(200, "[]"),
            (Method::Get, Some(name)) => match docs.get(&(workspace.clone(), name)) {
                Some(content) => reply(200, content),
                None => reply(404, ""),
            },
            (Method::Post, Some(name)) => {
                docs.insert(
                    (workspace.clone(), name),
                    String::from_utf8(body.to_vec()).unwrap(),
                );
                reply(200, "")
            }
            (Method::Delete, Some(name)) => {
                docs.remove(&(workspace.clone(), name));
                reply(200, "")
            }
            _ => reply(400, ""),
        })
    }
}

impl Connector for World {
    fn connect(&self, base_url: &str) -> Result<Box<dyn ApiClient>> {
        assert_eq!(base_url, "http://127.0.0.1:9");
        *self.connects.lock().unwrap() += 1;
        Ok(Box::new(self.clone()))
    }
}

struct NoWait;

impl Sleeper for NoWait {
    fn sleep(&self, _seconds: u64) {}
}

const BASE: (&str, &str) = ("ESCADRE_CLOUD_BASE_URL", "http://127.0.0.1:9");

fn account(var: &str, target: Option<&str>) -> AccountUse {
    AccountUse {
        service: CLOUD,
        key_var: var.into(),
        target: target.map(str::to_string),
    }
}

/// This machine on `fs`, and the accounts `CLOUD_API_KEY` and `PROD_CLOUD_API_KEY` in `world`.
fn pool<'a>(fs: &'a MemoryFs, world: &World) -> HostPool<'a> {
    let env = BTreeMap::from([(BASE.0.to_string(), BASE.1.to_string())]);
    let accounts = Accounts::new(
        vec![
            account("CLOUD_API_KEY", None),
            account("PROD_CLOUD_API_KEY", Some("prod")),
        ],
        &env,
        Arc::new(world.clone()),
        Arc::new(NoWait),
    );
    let run: Arc<dyn escadre_core::SshRunner> =
        Arc::new(|_: &[String], _: Option<&str>| -> escadre_core::SshOutput {
            unreachable!("no ssh")
        });
    HostPool::new(ctx_for(fs), vec![], run, None).with_accounts(accounts)
}

fn researcher(role: &str, target: Option<&str>, provider: &Arc<dyn Provider>) -> ResolvedAgent {
    named("researcher", role, target, provider)
}

/// The agent `name` on `provider`, rendered as an account renders it; on `target`, its account is
/// `PROD_CLOUD_API_KEY`.
fn named(
    name: &str,
    role: &str,
    target: Option<&str>,
    provider: &Arc<dyn Provider>,
) -> ResolvedAgent {
    let mut spec = spec(name);
    spec.provider = provider.name().into();
    spec.role = role.into();
    let resources = provider.render(&spec, &HostInfo::default()).unwrap();
    ResolvedAgent {
        spec,
        provider: provider.clone(),
        resources,
        target: target.map(|t| ResolvedTarget {
            name: t.into(),
            hosts: vec![],
            api_key: Some("PROD_CLOUD_API_KEY".into()),
        }),
        materialized: vec![],
        owner: None,
        audience: Default::default(),
    }
}

fn keys(values: &[(&str, &str)]) -> BTreeMap<String, String> {
    values
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Plans `agents` with `values` for `apply`, applies, and returns the `✓` lines with their
/// reports. `providers` are the built-ins; `cloud` is the API one.
fn apply_with(
    agents: &[ResolvedAgent],
    providers: &[Arc<dyn Provider>],
    hosts: &HostPool,
    dir: &std::path::Path,
    values: &BTreeMap<String, String>,
) -> Vec<(String, ChangeReport)> {
    hosts.accounts().add_keys(values);
    let state = read_state(dir).unwrap();
    let providers = resolver(providers.iter().cloned()).with_api(CLOUD);
    let inputs = PlanInputs {
        values: values.clone(),
        for_apply: true,
        ..PlanInputs::default()
    };
    let out = compute_plan_with(agents, &state, &providers, hosts, &inputs);
    assert_eq!(out.diagnostics, vec![]);
    let mut seen = Vec::new();
    apply_plan_with(
        &out.plan,
        &state,
        dir,
        &providers,
        hosts,
        &mut |c, report| {
            seen.push((
                format!("{}:{:?}", c.agent, c.action).to_lowercase(),
                report.clone(),
            ))
        },
    )
    .unwrap();
    seen
}

/// `apply_with` and `provider` alone.
fn apply(
    agents: &[ResolvedAgent],
    provider: &Arc<dyn Provider>,
    hosts: &HostPool,
    dir: &std::path::Path,
    values: &BTreeMap<String, String>,
) -> Vec<(String, ChangeReport)> {
    apply_with(agents, std::slice::from_ref(provider), hosts, dir, values)
}

const ID: &str = "api://CLOUD_API_KEY/cloud://agents/researcher";
const PROD_ID: &str = "api://PROD_CLOUD_API_KEY/cloud://agents/researcher";

#[test]
fn creates_updates_and_destroys_an_agent_in_its_account() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[("CLOUD_API_KEY", "sk-one")]);
    let note = |text: &str| ChangeReport {
        note: Some(text.into()),
        warnings: vec![],
    };
    let seen = apply(
        &[researcher("Research.\n", None, &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(
        seen,
        [(
            "researcher:create".to_string(),
            note("researcher lives in CLOUD_API_KEY at http://127.0.0.1:9")
        )]
    );
    assert_eq!(
        world.log(),
        [
            "GET /v1/docs (sk-one)",
            "GET /v1/docs/researcher (sk-one)",
            "POST /v1/docs/researcher (sk-one)"
        ]
    );
    assert!(fs.ops().is_empty(), "an account has no file system");
    assert_eq!(
        world.doc("acme", "researcher").as_deref(),
        Some("Research.\n")
    );
    let state = std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap();
    assert!(
        state.contains(&format!(
            "\"{ID}\": {{\n          \"label\": \"agents/researcher\",\n          \"account\": \"CLOUD_API_KEY\",\n          \"hash\": \"sha256-"
        )),
        "{state}"
    );

    // An edit in the account is drift, and the next apply restores it.
    world.set("acme", "researcher", "Changed.\n");
    let recorded = read_state(dir.path()).unwrap();
    let providers = resolver([provider.clone()]).with_api(CLOUD);
    let drift = detect_drift_with(&recorded, &providers, &hosts, &values);
    assert_eq!(drift.diagnostics, vec![]);
    assert_eq!(drift.items.len(), 1);
    // `read` can't write while drift reads, and the drift is still found.
    let scribbler = Arc::new(Cloud::scribbling());
    let scribbling = resolver([scribbler.clone() as Arc<dyn Provider>]).with_api(CLOUD);
    let again = detect_drift_with(&recorded, &scribbling, &hosts, &values);
    assert_eq!(
        (again.diagnostics, again.items),
        (drift.diagnostics.clone(), drift.items.clone())
    );
    assert_eq!(scribbler.scribbled(), [REFUSED]);
    assert_eq!(fs.read("/scribbled").unwrap(), None);
    assert_eq!(
        (
            drift.items[0].kind,
            drift.items[0].account.as_deref(),
            drift.items[0].label.as_str()
        ),
        (
            DriftKind::Changed,
            Some("CLOUD_API_KEY"),
            "agents/researcher"
        )
    );
    assert_eq!(
        serde_json::to_string(&drift.items[0]).unwrap(),
        r#"{"agent":"researcher","account":"CLOUD_API_KEY","label":"agents/researcher","kind":"changed"}"#
    );
    world.log();
    let seen = apply(
        &[researcher("Research.\n", None, &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(seen[0].0, "researcher:update");
    assert_eq!(
        world.doc("acme", "researcher").as_deref(),
        Some("Research.\n")
    );

    // Warnings of a write that succeeded come after its note, naming its agent.
    let seen = apply(
        &[researcher("Be untidy.\n", None, &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(
        seen[0].1.warnings,
        [
            Diagnostic::warning("cloud/cleanup", "couldn't delete the old copy")
                .with_agent("researcher")
        ]
    );
    world.log();
    let seen = apply(&[], &provider, &hosts, dir.path(), &values);
    assert_eq!(
        seen,
        [("researcher:destroy".to_string(), ChangeReport::default())]
    );
    assert_eq!(world.log(), ["DELETE /v1/docs/researcher (sk-one)"]);
    assert_eq!(world.doc("acme", "researcher"), None);
    assert_eq!(read_state(dir.path()).unwrap(), State::empty());
}

#[test]
fn shows_api_resources_with_their_account_in_json() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[("CLOUD_API_KEY", "sk-one")]);
    hosts.accounts().add_keys(&values);
    let providers = resolver([provider.clone()]).with_api(CLOUD);
    let inputs = PlanInputs {
        values,
        ..PlanInputs::default()
    };
    let agents = [researcher("Research.\n", Some("prod"), &provider)];
    let out = compute_plan_with(&agents, &State::empty(), &providers, &hosts, &inputs);
    assert_eq!(out.diagnostics, vec![]);
    let change = &out.plan.changes[0];
    assert_eq!(
        (change.action, change.target.as_deref()),
        (AgentAction::Create, Some("prod"))
    );
    assert_eq!(
        serde_json::to_value(&change.resources).unwrap(),
        serde_json::json!([{ "id": PROD_ID, "account": "PROD_CLOUD_API_KEY", "label": "agents/researcher", "action": "create" }])
    );
    assert!(
        escadre_core::render_plan(&out.plan, false, "escadre.yaml")
            .starts_with("\n  + researcher  cloud  create  on prod\n")
    );
    let _ = dir;
}

#[test]
fn plans_and_checks_drift_from_state_alone_without_the_key() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let providers = resolver([provider.clone()]).with_api(CLOUD);
    let plan = |role: &str| {
        let state = read_state(dir.path()).unwrap();
        compute_plan_with(
            &[researcher(role, None, &provider)],
            &state,
            &providers,
            &hosts,
            &PlanInputs::default(),
        )
    };
    let fresh = plan("Research.\n");
    assert_eq!(fresh.diagnostics, vec![]);
    let created = &fresh.plan.changes[0].resources[0];
    assert_eq!(
        (created.action, created.outside, created.id.as_str()),
        (ResourceAction::Create, None, ID)
    );
    apply(
        &[researcher("Research.\n", None, &provider)],
        &provider,
        &hosts,
        dir.path(),
        &keys(&[("CLOUD_API_KEY", "sk-one")]),
    );
    world.log();
    let fresh_hosts = pool(&fs, &world);
    let plan = |role: &str| {
        let state = read_state(dir.path()).unwrap();
        compute_plan_with(
            &[researcher(role, None, &provider)],
            &state,
            &providers,
            &fresh_hosts,
            &PlanInputs::default(),
        )
    };
    assert_eq!(plan("Research.\n").plan.changes, vec![]);
    let edited = plan("Research more.\n");
    assert_eq!(
        escadre_core::render_plan(&edited.plan, false, "escadre.yaml"),
        "\n  ~ researcher  cloud  update\n      ~ agents/researcher  (not checked: CLOUD_API_KEY isn't set)\n\n  1 to update\n"
    );
    let drift = detect_drift_with(
        &read_state(dir.path()).unwrap(),
        &providers,
        &fresh_hosts,
        &BTreeMap::new(),
    );
    assert_eq!(
        escadre_core::render_drift(&drift.items, false),
        "\n  ? researcher  agents/researcher  not checked, CLOUD_API_KEY isn't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n"
    );
    assert_eq!(world.log(), Vec::<String>::new(), "nothing was sent");
}

#[test]
fn moves_between_accounts_creating_before_removing() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme"), ("sk-prod", "prod")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[
        ("CLOUD_API_KEY", "sk-one"),
        ("PROD_CLOUD_API_KEY", "sk-prod"),
    ]);
    apply(
        &[researcher("Research.\n", None, &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    world.log();
    let seen = apply(
        &[researcher("Research.\n", Some("prod"), &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(seen[0].0, "researcher:update");
    assert_eq!(
        world.log(),
        [
            "GET /v1/docs/researcher (sk-one)",
            "GET /v1/docs (sk-prod)",
            "GET /v1/docs/researcher (sk-prod)",
            "POST /v1/docs/researcher (sk-prod)",
            "DELETE /v1/docs/researcher (sk-one)"
        ]
    );
    let state = read_state(dir.path()).unwrap();
    let agent = &state.agents["researcher"];
    assert_eq!(agent.target.as_deref(), Some("prod"));
    assert_eq!(agent.resources.keys().collect::<Vec<_>>(), [PROD_ID]);
    assert_eq!(
        state.accounts(),
        [(
            "cloud".to_string(),
            "PROD_CLOUD_API_KEY".to_string(),
            Some("prod".to_string())
        )]
    );
}

#[test]
fn reports_an_account_that_fails_once() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[("CLOUD_API_KEY", "sk-wrong")]);
    hosts.accounts().add_keys(&values);
    let providers = resolver([provider.clone()]).with_api(CLOUD);
    let inputs = PlanInputs {
        values,
        ..PlanInputs::default()
    };
    let out = compute_plan_with(
        &[
            researcher("Research.\n", None, &provider),
            named("writer", "Write.\n", None, &provider),
        ],
        &State::empty(),
        &providers,
        &hosts,
        &inputs,
    );
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "cloud/unauthorized",
            "the cloud rejected the key in CLOUD_API_KEY"
        )
        .with_agent("researcher")]
    );
    assert_eq!(
        world.log(),
        ["GET /v1/docs (sk-wrong)", "GET /v1/docs (sk-wrong)"],
        "an account that can't be listed isn't read"
    );

    // `drift` reads each resource state records there, and reports the failure once too.
    let mut state = State::empty();
    for name in ["researcher", "writer"] {
        let record = escadre_core::AgentState {
            provider: "cloud".into(),
            resources: [(
                format!("api://CLOUD_API_KEY/cloud://agents/{name}"),
                escadre_core::ResourceState {
                    label: format!("agents/{name}"),
                    account: Some("CLOUD_API_KEY".into()),
                    hash: "sha256-0".into(),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        state.agents.insert(name.into(), record);
    }
    let drift = detect_drift_with(&state, &providers, &hosts, &inputs.values);
    assert_eq!(
        (drift.items, drift.diagnostics),
        (
            vec![],
            vec![
                Diagnostic::error(
                    "cloud/unauthorized",
                    "the cloud rejected the key in CLOUD_API_KEY"
                )
                .with_agent("researcher")
            ]
        )
    );
    assert_eq!(
        world.log(),
        [
            "GET /v1/docs/researcher (sk-wrong)",
            "GET /v1/docs/writer (sk-wrong)"
        ]
    );
    let _ = dir;
}

#[test]
fn keeps_targets_naming_one_variable_one_account() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-prod", "prod")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[("PROD_CLOUD_API_KEY", "sk-prod")]);
    apply(
        &[researcher("Research.\n", Some("prod"), &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    let seen = apply(
        &[researcher("Research.\n", Some("live"), &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(seen, vec![], "no change");
}

#[test]
fn gives_accounts_no_file_system_and_the_key_only_through_http() {
    let world = World::new(&[("sk-one", "acme")]);
    let env = BTreeMap::from([(BASE.0.to_string(), BASE.1.to_string())]);
    let accounts = Accounts::new(
        vec![account("CLOUD_API_KEY", None)],
        &env,
        Arc::new(world.clone()),
        Arc::new(NoWait),
    );
    assert_eq!(accounts.uses(), [&account("CLOUD_API_KEY", None)]);
    let ctx = accounts.context("cloud", "CLOUD_API_KEY").unwrap();
    assert!(
        ctx.http.is_none() && ctx.env_present.is_empty(),
        "no key yet"
    );
    assert_eq!(
        ctx.account,
        Some(escadre_provider::Account {
            target: None,
            key_var: "CLOUD_API_KEY".into(),
            base_url: "http://127.0.0.1:9".into()
        })
    );
    assert_eq!(
        ctx.fs.read("/etc/passwd"),
        Err(Error::Message("cloud has no file system".into()))
    );
    assert_eq!(
        ctx.fs.exists("/"),
        Err(Error::Message("cloud has no file system".into()))
    );
    assert!(ctx.home.is_empty() && ctx.env.is_empty());
    drop(ctx);
    accounts.add_keys(&keys(&[("CLOUD_API_KEY", "sk-one"), ("OTHER", "x")]));
    let ctx = accounts.context("cloud", "CLOUD_API_KEY").unwrap();
    assert_eq!(
        ctx.env_present.iter().collect::<Vec<_>>(),
        ["CLOUD_API_KEY"]
    );
    let list = HttpRequest {
        method: Method::Get,
        path: "/v1/docs".into(),
        query: vec![],
        headers: vec![],
        body: vec![],
    };
    let response = ctx.http.unwrap().send(&list).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(world.log(), ["GET /v1/docs (sk-one)"]);
    // Each later context reuses the account's one transport.
    drop(ctx);
    for _ in 0..2 {
        let ctx = accounts.context("cloud", "CLOUD_API_KEY").unwrap();
        ctx.http.unwrap().send(&list).unwrap();
    }
    assert_eq!(
        world.log(),
        ["GET /v1/docs (sk-one)", "GET /v1/docs (sk-one)"]
    );
    assert_eq!(world.connects(), 1, "one client per account");
    assert_eq!(
        accounts.context("cloud", "NOPE").err(),
        Some(Error::Message("NOPE isn't a known cloud account".into()))
    );
    let bad = BTreeMap::from([(BASE.0.to_string(), "http://example.com".to_string())]);
    let accounts = Accounts::new(
        vec![account("CLOUD_API_KEY", None)],
        &bad,
        Arc::new(world),
        Arc::new(NoWait),
    );
    assert_eq!(
        accounts
            .context("cloud", "CLOUD_API_KEY")
            .err()
            .map(|e| e.into_diagnostic("x").code),
        Some("api/base-url".to_string())
    );
    let local = MemoryFs::new();
    assert!(
        ctx_for(&local).account("cloud", "CLOUD_API_KEY").is_err(),
        "a bare context has no account"
    );
}

#[test]
fn passes_the_id_within_its_account_to_owns() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme"), ("sk-prod", "prod")]);
    let hosts = pool(&fs, &world);
    let cloud: Arc<dyn Provider> = Arc::new(Cloud::default());
    let local = fake().arc();
    let both = [cloud.clone(), local.clone()];
    let values = keys(&[
        ("CLOUD_API_KEY", "sk-one"),
        ("PROD_CLOUD_API_KEY", "sk-prod"),
    ]);
    let actions = |seen: Vec<(String, ChangeReport)>| -> Vec<String> {
        seen.into_iter().map(|(line, _)| line).collect()
    };
    // A move, then a switch to a provider on this machine, then a destroy, each removing what
    // the account holds.
    apply(
        &[researcher("Research.\n", None, &cloud)],
        &cloud,
        &hosts,
        dir.path(),
        &values,
    );
    let moved = apply(
        &[researcher("Research.\n", Some("prod"), &cloud)],
        &cloud,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(actions(moved), ["researcher:update"]);
    assert_eq!(world.doc("acme", "researcher"), None);
    let mut on_fake = spec("researcher");
    on_fake.role = "Research.\n".into();
    let switched = apply_with(
        &[common::resolved(on_fake, &local)],
        &both,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(
        actions(switched),
        ["researcher:create", "researcher:destroy"]
    );
    assert_eq!(world.doc("prod", "researcher"), None);
    let back = apply_with(
        &[researcher("Research.\n", None, &cloud)],
        &both,
        &hosts,
        dir.path(),
        &values,
    );
    assert_eq!(actions(back), ["researcher:create", "researcher:destroy"]);
    let destroyed = apply_with(&[], &both, &hosts, dir.path(), &values);
    assert_eq!(actions(destroyed), ["researcher:destroy"]);
    assert_eq!(world.doc("acme", "researcher"), None);
    assert_eq!(read_state(dir.path()).unwrap(), State::empty());

    // An id the provider doesn't own, written into an account by hand, is still refused, by the
    // name it has there.
    let mut state = State::empty();
    let record = escadre_core::AgentState {
        provider: "cloud".into(),
        resources: [(
            "api://CLOUD_API_KEY/elsewhere://agents/researcher".to_string(),
            escadre_core::ResourceState {
                label: "agents/researcher".into(),
                account: Some("CLOUD_API_KEY".into()),
                hash: "sha256-0".into(),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    };
    state.agents.insert("researcher".into(), record);
    let out = compute_plan_with(
        &[],
        &state,
        &resolver([cloud.clone()]).with_api(CLOUD),
        &hosts,
        &PlanInputs {
            values,
            for_apply: true,
            ..PlanInputs::default()
        },
    );
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "provider/failed",
            "cloud doesn't manage elsewhere://agents/researcher"
        )
        .with_agent("researcher")]
    );
}

#[test]
fn turns_a_note_that_fails_into_a_warning_after_the_change() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[("CLOUD_API_KEY", "sk-one")]);
    let seen = apply(
        &[named("mute", "Research.\n", None, &provider)],
        &provider,
        &hosts,
        dir.path(),
        &values,
    );
    // The change is done: the warnings its write left, then the note it couldn't give, all
    // warnings, all naming it.
    assert_eq!(
        seen,
        [(
            "mute:create".to_string(),
            ChangeReport {
                note: None,
                warnings: vec![
                    Diagnostic::warning(
                        "provider/failed",
                        "escadre-provider-cloud failed on takeWarnings"
                    )
                    .with_agent("mute"),
                    Diagnostic::warning("provider/failed", "the cloud has no note for mute")
                        .with_agent("mute"),
                ],
            }
        )]
    );
    assert_eq!(world.doc("acme", "mute").as_deref(), Some("Research.\n"));
    assert!(read_state(dir.path()).unwrap().agents.contains_key("mute"));
}

#[test]
fn reads_the_old_account_first_and_only_with_its_key() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme"), ("sk-prod", "prod")]);
    let cloud = Arc::new(Cloud::scribbling());
    let provider: Arc<dyn Provider> = cloud.clone();
    let providers = resolver([provider.clone()]).with_api(CLOUD);
    apply(
        &[researcher("Research.\n", None, &provider)],
        &provider,
        &pool(&fs, &world),
        dir.path(),
        &keys(&[("CLOUD_API_KEY", "sk-one")]),
    );
    world.log();
    cloud.scribbled();
    let state = read_state(dir.path()).unwrap();
    let plan_move = |values: &[(&str, &str)]| {
        let hosts = pool(&fs, &world);
        hosts.accounts().add_keys(&keys(values));
        let inputs = PlanInputs {
            values: keys(values),
            ..PlanInputs::default()
        };
        let agents = [researcher("Research.\n", Some("prod"), &provider)];
        compute_plan_with(&agents, &state, &providers, &hosts, &inputs)
    };

    // The old account rejects its key: the agent stops there, before the new account hears of it.
    let out = plan_move(&[
        ("CLOUD_API_KEY", "sk-revoked"),
        ("PROD_CLOUD_API_KEY", "sk-prod"),
    ]);
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "cloud/unauthorized",
            "the cloud rejected the key in CLOUD_API_KEY"
        )
        .with_agent("researcher")]
    );
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(world.log(), ["GET /v1/docs/researcher (sk-revoked)"]);
    // Reading the old account can't write either.
    assert_eq!(cloud.scribbled(), [REFUSED]);

    // Without the old key, the old account isn't read; the new one is, and the move is planned.
    let out = plan_move(&[("PROD_CLOUD_API_KEY", "sk-prod")]);
    assert_eq!(out.diagnostics, vec![]);
    // Its `read` tried to write and was refused, and the move is planned all the same.
    assert_eq!(cloud.scribbled(), [REFUSED]);
    assert_eq!(fs.read("/scribbled").unwrap(), None);
    let resources: Vec<(&str, ResourceAction)> = out.plan.changes[0]
        .resources
        .iter()
        .map(|r| (r.id.as_str(), r.action))
        .collect();
    assert_eq!(
        resources,
        [
            (PROD_ID, ResourceAction::Create),
            (ID, ResourceAction::Delete)
        ]
    );
    assert_eq!(
        world.log(),
        [
            "GET /v1/docs (sk-prod)",
            "GET /v1/docs/researcher (sk-prod)"
        ]
    );
}

#[test]
fn reports_every_warning_a_change_leaves() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let seen = apply(
        &[researcher(
            "Be untidy, then untidy again.\n",
            None,
            &provider,
        )],
        &provider,
        &hosts,
        dir.path(),
        &keys(&[("CLOUD_API_KEY", "sk-one")]),
    );
    let cleanup = Diagnostic::warning("cloud/cleanup", "couldn't delete the old copy")
        .with_agent("researcher");
    assert_eq!(seen[0].1.warnings, [cleanup.clone(), cleanup]);
}

/// The providers of `inner`, each resolved once, then failing: as if a plugin stopped answering
/// right after a change's write.
struct Flaky {
    inner: common::FakeResolver,
    resolved: Mutex<usize>,
}

impl ProviderResolver for Flaky {
    fn builtins(&self) -> Vec<String> {
        self.inner.builtins()
    }
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        let mut resolved = self.resolved.lock().unwrap();
        *resolved += 1;
        if *resolved > 1 {
            return Err(Error::Message(format!("{name} stopped answering")));
        }
        self.inner.resolve(name)
    }
    fn api_service(&self, provider: &str) -> Option<escadre_core::ApiService> {
        self.inner.api_service(provider)
    }
}

#[test]
fn warns_when_the_provider_of_a_done_change_cant_be_found_again() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let values = keys(&[("CLOUD_API_KEY", "sk-one")]);
    hosts.accounts().add_keys(&values);
    let inputs = PlanInputs {
        values,
        for_apply: true,
        ..PlanInputs::default()
    };
    let agents = [researcher("Research.\n", None, &provider)];
    let planned = resolver([provider.clone()]).with_api(CLOUD);
    let out = compute_plan_with(&agents, &State::empty(), &planned, &hosts, &inputs);
    let flaky = Flaky {
        inner: planned,
        resolved: Mutex::new(0),
    };
    let mut seen = Vec::new();
    apply_plan_with(
        &out.plan,
        &State::empty(),
        dir.path(),
        &flaky,
        &hosts,
        &mut |c, report| seen.push((c.agent.clone(), report.clone())),
    )
    .unwrap();
    assert_eq!(
        seen,
        [(
            "researcher".to_string(),
            ChangeReport {
                note: None,
                warnings: vec![
                    Diagnostic::warning("provider/failed", "cloud stopped answering")
                        .with_agent("researcher")
                ],
            }
        )]
    );
    assert_eq!(
        world.doc("acme", "researcher").as_deref(),
        Some("Research.\n")
    );
}

/// An agent of `provider` recorded on `target`, with one resource in the account whose key is in
/// `var`.
fn recorded_in(provider: &str, var: &str, target: Option<&str>) -> escadre_core::AgentState {
    escadre_core::AgentState {
        provider: provider.into(),
        target: target.map(str::to_string),
        resources: [(
            format!("api://{var}/cloud://agents/x"),
            escadre_core::ResourceState {
                label: "agents/x".into(),
                account: Some(var.into()),
                hash: "sha256-0".into(),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    }
}

#[test]
fn finds_every_account_a_command_may_reach() {
    let provider: Arc<dyn Provider> = Arc::new(Cloud::default());
    let local: Arc<dyn Provider> = Arc::new(fake());
    let providers = resolver([provider.clone(), local.clone()]).with_api(CLOUD);
    let agents = [
        named("writer", "Write.\n", Some("prod"), &provider),
        researcher("Research.\n", None, &provider),
        named("helper", "Help.\n", None, &provider),
        named("editor", "Edit.\n", Some("live"), &provider),
        named("local", "Here.\n", None, &local),
    ];
    let mut state = State::empty();
    for (name, record) in [
        (
            "old",
            recorded_in("cloud", "OLD_CLOUD_API_KEY", Some("old")),
        ),
        (
            "moved",
            recorded_in("cloud", "PROD_CLOUD_API_KEY", Some("staging")),
        ),
        ("gone", recorded_in("fake", "FAKE_API_KEY", None)),
    ] {
        state.agents.insert(name.into(), record);
    }
    // Config order, then state's; each account once, with the target that names it first. A
    // provider that isn't an API provider has no account, whatever state says.
    assert_eq!(
        escadre_core::accounts_in_use(&agents, &state, &providers),
        [
            account("PROD_CLOUD_API_KEY", Some("prod")),
            account("CLOUD_API_KEY", None),
            account("OLD_CLOUD_API_KEY", Some("old")),
        ]
    );
    assert_eq!(
        escadre_core::accounts_in_use(&agents, &state, &resolver([provider, local])),
        [],
        "no API provider, no account"
    );
}

/// A connector that never builds a client.
struct Refusing(Error);

impl Connector for Refusing {
    fn connect(&self, base_url: &str) -> Result<Box<dyn ApiClient>> {
        assert_eq!(base_url, "http://127.0.0.1:9");
        Err(self.0.clone())
    }
}

#[test]
fn says_which_account_a_client_cant_be_built_for() {
    let env = BTreeMap::from([(BASE.0.to_string(), BASE.1.to_string())]);
    let refusing = |error: Error| {
        let accounts = Accounts::new(
            vec![account("CLOUD_API_KEY", None)],
            &env,
            Arc::new(Refusing(error)),
            Arc::new(NoWait),
        );
        assert!(
            accounts.context("cloud", "CLOUD_API_KEY").is_ok(),
            "no client is built without the key"
        );
        accounts.add_keys(&keys(&[("CLOUD_API_KEY", "sk-canary-77c0de")]));
        accounts.context("cloud", "CLOUD_API_KEY").err()
    };
    // A refusal given as a message: nothing can be sent there.
    assert_eq!(
        refusing(Error::Message("only 127.0.0.2 is reachable".into())),
        Some(Error::from(
            Diagnostic::error(
                "api/unreachable",
                "can't reach http://127.0.0.1:9: only 127.0.0.2 is reachable"
            )
            .with_fix("check your network connection, and ESCADRE_CLOUD_BASE_URL if you set it")
        ))
    );
    // A diagnostic, `api/proxy`'s, stays as the connector gave it.
    let proxy = Error::from(
        Diagnostic::error("api/proxy", "HTTPS_PROXY uses socks5").with_fix("use another"),
    );
    assert_eq!(refusing(proxy.clone()), Some(proxy));
}

#[test]
fn takes_nothing_over_switching_between_an_account_and_this_machine() {
    let (fs, dir) = (MemoryFs::new(), write_fixture(&[]));
    let world = World::new(&[("sk-one", "acme")]);
    let hosts = pool(&fs, &world);
    let values = keys(&[("CLOUD_API_KEY", "sk-one")]);
    let cloud: Arc<dyn Provider> = Arc::new(Cloud::default());
    let local: Arc<dyn Provider> = Arc::new(fake());
    // A file provider whose one file sits at the id the account's document is recorded under.
    let mimic: Arc<dyn Provider> = Arc::new(fake().named("mimic").with_render(|a| {
        vec![Resource {
            id: ID.into(),
            label: "mimic".into(),
            content: a.role.clone(),
            channel: None,
            uploads: Vec::new(),
        }]
    }));
    let all = [cloud.clone(), local.clone(), mimic.clone()];
    let on = |provider: &Arc<dyn Provider>| [named("researcher", "Research.\n", None, provider)];
    // Each change as (provider, action, after create, its resources).
    type Planned = Vec<(String, AgentAction, bool, Vec<(String, ResourceAction)>)>;
    let plan = |provider: &Arc<dyn Provider>, dir: &std::path::Path| -> Planned {
        hosts.accounts().add_keys(&values);
        let inputs = PlanInputs {
            values: values.clone(),
            ..PlanInputs::default()
        };
        let state = read_state(dir).unwrap();
        let providers = resolver(all.iter().cloned()).with_api(CLOUD);
        let out = compute_plan_with(&on(provider), &state, &providers, &hosts, &inputs);
        assert_eq!(out.diagnostics, vec![]);
        out.plan
            .changes
            .iter()
            .map(|c| {
                let resources = c.resources.iter().map(|r| (r.id.clone(), r.action));
                (
                    c.provider.clone(),
                    c.action,
                    c.after_create,
                    resources.collect(),
                )
            })
            .collect()
    };
    let switch = |from: &str, from_id: &str, to: &str, to_id: &str| -> Planned {
        vec![
            (
                to.into(),
                AgentAction::Create,
                false,
                vec![(to_id.into(), ResourceAction::Create)],
            ),
            (
                from.into(),
                AgentAction::Destroy,
                true,
                vec![(from_id.into(), ResourceAction::Delete)],
            ),
        ]
    };
    const ROLE: &str = "mem:/researcher/role";
    apply_with(&on(&cloud), &all, &hosts, dir.path(), &values);

    // There and back, M6's plan: a create, then the old record's destroy.
    assert_eq!(plan(&local, dir.path()), switch("cloud", ID, "fake", ROLE));
    apply_with(&on(&local), &all, &hosts, dir.path(), &values);
    assert_eq!(world.doc("acme", "researcher"), None);
    assert_eq!(plan(&cloud, dir.path()), switch("fake", ROLE, "cloud", ID));
    apply_with(&on(&cloud), &all, &hosts, dir.path(), &values);
    assert_eq!(fs.files().keys().collect::<Vec<_>>(), Vec::<&String>::new());
    // Nor is the account's document taken over by a file recorded at its id (final review
    // m7): the file is a create, never an update compared with the document's hash.
    assert_eq!(
        plan(&mimic, dir.path()),
        vec![
            (
                "mimic".into(),
                AgentAction::Create,
                false,
                vec![(ID.into(), ResourceAction::Create)]
            ),
            ("cloud".into(), AgentAction::Destroy, true, vec![]),
        ]
    );

    // Even a file recorded at the document's id isn't taken over by the account.
    let elsewhere = write_fixture(&[]);
    apply_with(&on(&mimic), &all, &hosts, elsewhere.path(), &values);
    assert_eq!(fs.files().keys().collect::<Vec<_>>(), [ID]);
    assert_eq!(
        plan(&cloud, elsewhere.path())[0],
        (
            "cloud".into(),
            AgentAction::Create,
            false,
            vec![(ID.into(), ResourceAction::Create)]
        )
    );
}
