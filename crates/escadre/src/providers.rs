use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};

use escadre_claude_code::ClaudeCode;
use escadre_codex::Codex;
use escadre_core::{ProviderResolver, is_name};
use escadre_openclaw::OpenClaw;
use escadre_provider::plugin::{ExternalProvider, StderrSink};
use escadre_provider::{
    AgentSpec, Capabilities, ChangeAction, Diagnostic, Error, HostInfo, Provider, ProviderContext,
    Resource, Result,
};

use crate::mask::Masker;

/// What resolving a name gave, kept so each plugin starts at most once.
type Outcome = Result<Option<Arc<dyn Provider>>>;

/// Built-in providers first, then `escadre-provider-<name>` executables on `PATH`, each started at most once.
pub struct Providers<'a> {
    builtins: Vec<Arc<dyn Provider>>,
    path: Option<OsString>,
    started: Mutex<HashMap<String, Outcome>>,
    /// Where plugins' stderr lines go.
    stderr: StderrSink,
    /// What plugins' words are masked with.
    masker: Masker,
    /// Every value Escadre could know, given to `masker` right before the first plugin starts,
    /// and never read when none does.
    known: Box<dyn Fn() -> Vec<(String, String)> + 'a>,
    knows: Once,
}

impl<'a> Providers<'a> {
    pub fn new(
        path: Option<OsString>,
        stderr: StderrSink,
        masker: Masker,
        known: Box<dyn Fn() -> Vec<(String, String)> + 'a>,
    ) -> Self {
        Providers {
            builtins: vec![Arc::new(ClaudeCode), Arc::new(Codex), Arc::new(OpenClaw)],
            path,
            started: Mutex::new(HashMap::new()),
            stderr,
            masker,
            known,
            knows: Once::new(),
        }
    }
}

impl ProviderResolver for Providers<'_> {
    fn builtins(&self) -> Vec<String> {
        self.builtins.iter().map(|p| p.name().to_string()).collect()
    }

    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        if let Some(builtin) = self.builtins.iter().find(|p| p.name() == name) {
            return Ok(Some(builtin.clone()));
        }
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(outcome) = started.get(name) {
            return outcome.clone();
        }
        let outcome = match find_plugin(name, self.path.as_deref()) {
            Some(program) => {
                self.knows
                    .call_once(|| self.masker.add_known(&(self.known)()));
                let masker = self.masker.clone();
                ExternalProvider::spawn(name, &program, self.path.as_deref(), self.stderr.clone())
                    .map(|plugin| Some(Arc::new(Masked { plugin, masker }) as Arc<dyn Provider>))
                    .map_err(|error| masked_error(&self.masker, error))
            }
            None => Ok(None),
        };
        started.insert(name.to_string(), outcome.clone());
        outcome
    }
}

/// A plugin whose words reach Escadre masked with every value it knows (M4 spec §2.4): its
/// diagnostics, errors, gateway names, hints and fixes. Its ids, labels and contents are data,
/// compared and checked like any provider's.
struct Masked {
    plugin: ExternalProvider,
    masker: Masker,
}

impl Masked {
    fn diagnostics(&self, found: Vec<Diagnostic>) -> Vec<Diagnostic> {
        found
            .into_iter()
            .map(|d| masked_diagnostic(&self.masker, d))
            .collect()
    }

    fn result<T>(&self, result: Result<T>) -> Result<T> {
        result.map_err(|error| masked_error(&self.masker, error))
    }

    fn text(&self, result: Result<Option<String>>) -> Result<Option<String>> {
        self.result(result)
            .map(|text| text.map(|t| self.masker.apply_to_plugin_output(&t)))
    }
}

fn masked_diagnostic(masker: &Masker, mut d: Diagnostic) -> Diagnostic {
    d.message = masker.apply_to_plugin_output(&d.message);
    d.fix = d.fix.map(|fix| masker.apply_to_plugin_output(&fix));
    d
}

fn masked_error(masker: &Masker, error: Error) -> Error {
    match error {
        Error::Diagnostic(d) => Error::Diagnostic(Box::new(masked_diagnostic(masker, *d))),
        Error::Message(message) => Error::Message(masker.apply_to_plugin_output(&message)),
    }
}

impl Provider for Masked {
    fn name(&self) -> &str {
        self.plugin.name()
    }
    fn env(&self) -> Vec<String> {
        self.plugin.env()
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        self.diagnostics(self.plugin.check(agent))
    }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        self.result(self.plugin.render(agent, host))
    }
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        self.result(self.plugin.inspect(agent, ctx))
            .map(|found| self.diagnostics(found))
    }
    fn owns(&self, id: &str) -> bool {
        self.plugin.owns(id)
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        self.result(self.plugin.read(id, ctx))
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        self.result(self.plugin.write(resource, ctx))
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        self.result(self.plugin.remove(id, ctx))
    }
    fn capabilities(&self) -> Capabilities {
        self.plugin.capabilities()
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        self.plugin.materializes(agent)
    }
    fn env_presence(&self) -> Vec<String> {
        self.plugin.env_presence()
    }
    fn gateway_name(&self, agent: &str) -> Result<Option<String>> {
        self.text(self.plugin.gateway_name(agent))
    }
    fn gateway_hint(&self, agent: &str, action: ChangeAction) -> Result<Option<String>> {
        self.text(self.plugin.gateway_hint(agent, action))
    }
    fn unmanaged_fix(&self, agent: &AgentSpec, resource: &Resource) -> Result<Option<String>> {
        self.text(self.plugin.unmanaged_fix(agent, resource))
    }
}

/// `escadre-provider-<name>` in the first `PATH` directory that has it as an executable file.
/// Names that aren't valid provider names are never looked up.
fn find_plugin(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if !is_name(name) {
        return None;
    }
    let file = format!("escadre-provider-{name}");
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_up_valid_names_on_path_only() {
        let dir = tempfile::TempDir::new().unwrap();
        let plugin = dir.path().join("escadre-provider-acme");
        std::fs::write(&plugin, "#!/bin/sh\n").unwrap();
        let path = Some(dir.path().as_os_str());
        assert_eq!(find_plugin("acme", path), None, "not executable yet");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(find_plugin("acme", path), Some(plugin));
        }
        assert_eq!(find_plugin("../acme", path), None);
        assert_eq!(find_plugin("acme", None), None);
        let long = "a".repeat(64);
        assert_eq!(find_plugin(&long, path), None, "64 characters");
    }

    #[test]
    fn skips_relative_path_entries() {
        let relative = std::path::PathBuf::from("relative");
        let path = std::ffi::OsString::from(relative);
        assert_eq!(find_plugin("fake", Some(&path)), None, "relative path");
        let empty = std::ffi::OsString::from(":");
        assert_eq!(find_plugin("fake", Some(&empty)), None, "empty entry");
    }
}
