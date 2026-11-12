use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use escadre_claude_code::ClaudeCode;
use escadre_codex::Codex;
use escadre_core::{ProviderResolver, is_name};
use escadre_openclaw::OpenClaw;
use escadre_provider::plugin::{ExternalProvider, StderrSink};
use escadre_provider::{Provider, Result};

/// What resolving a name gave, kept so each plugin starts at most once.
type Outcome = Result<Option<Arc<dyn Provider>>>;

/// Built-in providers first, then `escadre-provider-<name>` executables on `PATH`, each started at most once.
pub struct Providers {
    builtins: Vec<Arc<dyn Provider>>,
    path: Option<OsString>,
    started: Mutex<HashMap<String, Outcome>>,
    /// Where plugins' stderr lines go.
    stderr: StderrSink,
}

impl Providers {
    pub fn new(path: Option<OsString>, stderr: StderrSink) -> Self {
        Providers {
            builtins: vec![Arc::new(ClaudeCode), Arc::new(Codex), Arc::new(OpenClaw)],
            path,
            started: Mutex::new(HashMap::new()),
            stderr,
        }
    }
}

impl ProviderResolver for Providers {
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
                ExternalProvider::spawn(name, &program, self.path.as_deref(), self.stderr.clone())
                    .map(|p| Some(Arc::new(p) as Arc<dyn Provider>))
            }
            None => Ok(None),
        };
        started.insert(name.to_string(), outcome.clone());
        outcome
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
