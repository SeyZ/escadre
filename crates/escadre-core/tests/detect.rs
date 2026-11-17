//! Running a provider's `detect` on a placement (M7 spec §3.1, §5): read-only, nothing sent to an
//! account, the base URL warning from the core's own service, and host keys on a host's warnings.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::{CLOUD, ctx_for};
use escadre_core::{
    AccountUse, Accounts, ApiClient, Connector, HostPool, Hosts, Sleeper, SshOutput, SshRunner,
    create_files, detect_account, detect_on, detect_starters,
};
use escadre_provider::http::{HttpResponse, Method};
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Error, HostInfo, Probe, Provider,
    ProviderContext, Resource, Result, Starter,
};

/// An API provider whose `detect` reports its account installed when its key variable is
/// present, and records whether it was handed a transport.
#[derive(Default)]
struct Cloud {
    saw_transport: Mutex<Vec<bool>>,
}

impl Provider for Cloud {
    fn name(&self) -> &str {
        "cloud"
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
    fn detect(&self, ctx: &DetectContext) -> Detection {
        self.saw_transport
            .lock()
            .unwrap()
            .push(ctx.host.http.is_some());
        let installed = ctx
            .host
            .account
            .as_ref()
            .is_some_and(|a| ctx.host.env_present.contains(&a.key_var));
        Detection {
            installed,
            ..Detection::default()
        }
    }
}

/// Clients that fail the test if anything is ever sent.
struct NeverSends;

impl ApiClient for NeverSends {
    fn exchange(
        &self,
        method: Method,
        url: &str,
        _headers: &[(String, String)],
        _body: &[u8],
    ) -> std::result::Result<HttpResponse, String> {
        panic!("detecting sent {method:?} {url}");
    }
}

impl Connector for NeverSends {
    fn connect(&self, _base_url: &str) -> Result<Box<dyn ApiClient>> {
        Ok(Box::new(NeverSends))
    }
}

struct NoWait;

impl Sleeper for NoWait {
    fn sleep(&self, _seconds: u64) {}
}

fn no_ssh() -> Arc<dyn SshRunner> {
    Arc::new(|_: &[String], _: Option<&str>| -> SshOutput { unreachable!("no host") })
}

/// `detect_account` on the default `cloud` account with its key known, under `env`.
fn detect_cloud(env: &[(&str, &str)]) -> (Detection, Vec<bool>) {
    let env: BTreeMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let accounts = Accounts::new(
        vec![AccountUse {
            service: CLOUD,
            key_var: "CLOUD_API_KEY".into(),
            target: None,
        }],
        &env,
        Arc::new(NeverSends),
        Arc::new(NoWait),
    );
    accounts.add_keys(&BTreeMap::from([(
        "CLOUD_API_KEY".to_string(),
        "sk-test-detect-0001".to_string(),
    )]));
    let fs = MemoryFs::new();
    let hosts = HostPool::new(ctx_for(&fs), vec![], no_ssh(), None).with_accounts(accounts);
    let cloud = Cloud::default();
    let detection = detect_account(&cloud, &CLOUD, &hosts, "CLOUD_API_KEY");
    let saw = cloud.saw_transport.lock().unwrap().clone();
    (detection, saw)
}

#[test]
fn says_which_base_url_an_override_talks_to() {
    let (detection, _) = detect_cloud(&[("ESCADRE_CLOUD_BASE_URL", "http://127.0.0.1:4010/")]);
    assert_eq!(
        detection,
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "cloud/base-url",
                    "ESCADRE_CLOUD_BASE_URL is set, so Escadre talks to http://127.0.0.1:4010",
                )
                .with_fix("unset it to use https://api.cloud.test")
            ],
        }
    );
    for env in [
        &[][..],
        &[("ESCADRE_CLOUD_BASE_URL", "https://api.cloud.test/")][..],
    ] {
        assert_eq!(
            detect_cloud(env).0,
            Detection {
                installed: true,
                ..Detection::default()
            },
            "{env:?}"
        );
    }
}

#[test]
fn detects_an_account_without_its_transport() {
    // The key is known, so the account's context carries a transport; `detect` never gets it.
    let (detection, saw) = detect_cloud(&[]);
    assert!(detection.installed);
    assert_eq!(saw, [false]);
}

/// A tool provider whose `detect` warns that `tool` isn't on `PATH`, and tries to write.
struct Tool;

impl Provider for Tool {
    fn name(&self) -> &str {
        "tool"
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
    fn detect(&self, ctx: &DetectContext) -> Detection {
        let refused = ctx.host.fs.write("/home/test/x", "x").err();
        let found = ctx.probe.which("tool").ok().flatten();
        Detection {
            installed: found.is_some(),
            version: None,
            diagnostics: vec![
                Diagnostic::warning("tool/not-on-path", "~/.tool exists, but tool isn't on PATH")
                    .with_fix("add its directory to PATH"),
                Diagnostic::warning(
                    "tool/write",
                    refused.map(|e| e.to_string()).unwrap_or_default(),
                ),
            ],
        }
    }
}

/// This machine and `ci-1.internal`, both on `fs`, each probed with a fake that finds nothing.
struct TwoHosts<'a>(&'a MemoryFs);

impl Hosts for TwoHosts<'_> {
    fn context(
        &self,
        host: Option<&str>,
        _env_keys: &[String],
        _presence_keys: &[String],
    ) -> Result<ProviderContext<'_>> {
        match host {
            None | Some("ci-1.internal") => Ok(ctx_for(self.0)),
            Some(key) => Err(Error::Message(format!("{key} isn't a known host"))),
        }
    }
    fn probe(&self, _host: Option<&str>) -> Result<Box<dyn Probe + '_>> {
        Ok(Box::new(FakeProbe::new()))
    }
}

#[test]
fn names_the_host_and_its_ssh_path_in_a_hosts_warnings() {
    let fs = MemoryFs::new();
    let hosts = TwoHosts(&fs);
    let refusal = Diagnostic::warning("tool/write", "tool tried to write while detecting");
    let local = detect_on(&Tool, &hosts, None);
    assert_eq!(
        local.diagnostics,
        [
            Diagnostic::warning("tool/not-on-path", "~/.tool exists, but tool isn't on PATH")
                .with_fix("add its directory to PATH"),
            refusal.clone(),
        ]
    );
    let remote = detect_on(&Tool, &hosts, Some("ci-1.internal"));
    assert_eq!(
        remote.diagnostics,
        [
            Diagnostic::warning(
                "tool/not-on-path",
                "~/.tool exists, but tool isn't on the PATH of SSH sessions"
            )
            .with_fix("add it to PATH in a file non-interactive shells read, like ~/.bashrc")
            .with_host("ci-1.internal"),
            refusal.with_host("ci-1.internal"),
        ]
    );
    let unknown = detect_on(&Tool, &hosts, Some("ci-2.internal"));
    assert!(!unknown.installed);
    assert_eq!(
        unknown.diagnostics,
        [
            Diagnostic::warning("provider/failed", "ci-2.internal isn't a known host")
                .with_host("ci-2.internal")
        ]
    );
}

#[test]
fn never_overwrites_a_file_that_appeared_since_the_check() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("roles")).unwrap();
    std::fs::write(dir.path().join("roles/assistant.md"), "mine\n").unwrap();
    let files = [
        ("escadre.yaml".to_string(), "version: 1\n".to_string()),
        ("roles/assistant.md".to_string(), "new\n".to_string()),
    ];
    assert_eq!(
        create_files(dir.path(), &files),
        Err(vec![Diagnostic::error(
            "init/failed",
            "roles/assistant.md already exists"
        )])
    );
    assert!(!dir.path().join("escadre.yaml").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("roles/assistant.md")).unwrap(),
        "mine\n"
    );
    // The directories it made go too, newest first; the ones that were there stay.
    let files = [
        ("a/b/one.md".to_string(), "1\n".to_string()),
        ("roles/assistant.md".to_string(), "new\n".to_string()),
    ];
    assert!(create_files(dir.path(), &files).is_err());
    assert!(!dir.path().join("a").exists());
    assert!(dir.path().join("roles").is_dir());
}

#[test]
fn removes_the_directories_it_made_when_a_deeper_one_cant_be_made() {
    let dir = tempfile::TempDir::new().unwrap();
    // `new` is made, then the name below it is too long for any file system.
    let relative = format!("new/{}/f.md", "x".repeat(300));
    let found = create_files(dir.path(), &[(relative.clone(), "x\n".to_string())]).unwrap_err();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .message
            .starts_with(&format!("can't write {relative}: ")),
        "{found:?}"
    );
    assert!(!dir.path().join("new").exists());
}

/// `tool`, installed, with a starter, whose `inspect` tries to write.
struct Writer;

impl Provider for Writer {
    fn name(&self) -> &str {
        "tool"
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
    fn detect(&self, _ctx: &DetectContext) -> Detection {
        Detection {
            installed: true,
            ..Detection::default()
        }
    }
    fn starter(&self) -> Option<Starter> {
        Some(Starter::default())
    }
    fn inspect(&self, _agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        ctx.fs.write("/home/test/inspected", "x")?;
        Ok(Vec::new())
    }
}

#[test]
fn inspects_a_starter_read_only() {
    let fs = MemoryFs::new();
    let hosts = TwoHosts(&fs);
    let providers = common::resolver([Arc::new(Writer) as Arc<dyn Provider>]);
    let detected = detect_starters(
        &providers,
        &hosts,
        std::path::Path::new("/p"),
        "escadre.yaml",
    );
    assert_eq!(
        escadre_provider::FileSystem::read(&fs, "/home/test/inspected").unwrap(),
        None
    );
    assert_eq!(
        detected.diagnostics[0],
        Diagnostic::warning(
            "init/not-ready",
            "left tool out: tool tried to write while inspecting"
        )
    );
}
