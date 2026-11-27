//! `init` (M7 spec §6): the starter agents for the tools this machine has, the files they go in,
//! and what `init` prints. Nothing here overwrites a file.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use escadre_provider::{
    AgentSpec, Diagnostic, InspectState, Provider, ReadOnlyFs, Rights, Starter,
};

use crate::ansi::green;
use crate::create::{create_new, create_parents, remove_created};
use crate::detect::detect_on;
use crate::hosts::Hosts;
use crate::resolve::ProviderResolver;
use crate::rights::parse_right;

/// `roles/assistant.md`, exactly.
pub const STARTER_ROLE: &str = "You are a careful assistant.\n\nBefore you change anything, say what you're about to do and why. Keep changes small, and ask when a request is unclear.\n";

/// The role file every starter agent shares, relative to the config's directory.
pub const STARTER_ROLE_PATH: &str = "roles/assistant.md";

/// One provider as `init` found it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub provider: String,
    pub installed: bool,
    pub version: Option<String>,
    /// Installed, and its `inspect` returned no error.
    pub ready: bool,
}

/// What `init` found on this machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detected {
    /// Every built-in provider with a starter, in built-in order.
    pub found: Vec<Found>,
    /// The agents to write, in built-in order.
    pub agents: Vec<StarterAgent>,
    /// `detect`'s warnings, then `init/not-ready`, `init/no-starter` and `init/none-detected`, in
    /// that order.
    pub diagnostics: Vec<Diagnostic>,
}

/// An agent `init` writes.
#[derive(Clone, Debug, PartialEq)]
pub struct StarterAgent {
    pub name: String,
    pub provider: String,
    pub starter: Starter,
    pub version: Option<String>,
}

/// §6.3: `assistant` alone, `<provider>-assistant` each otherwise.
fn names(agents: &mut [StarterAgent]) {
    let several = agents.len() > 1;
    for agent in agents {
        agent.name = if several {
            format!("{}-assistant", agent.provider)
        } else {
            "assistant".into()
        };
    }
}

/// The spec `inspect` sees for a starter: the role, the workspace under `dir`, the rights.
pub(crate) fn starter_spec(name: &str, provider: &str, starter: &Starter, dir: &Path) -> AgentSpec {
    let parse = |list: &[String]| list.iter().filter_map(|r| parse_right(r)).collect();
    AgentSpec {
        name: name.into(),
        provider: provider.into(),
        model: starter.model.clone(),
        workspace: starter
            .workspace
            .then(|| dir.join("agents").join(name).to_string_lossy().into_owned()),
        role: STARTER_ROLE.into(),
        rights: Rights {
            allow: parse(&starter.allow),
            ask: parse(&starter.ask),
            deny: parse(&starter.deny),
        },
        ..AgentSpec::default()
    }
}

/// Runs `detect` on this machine for every built-in provider but the API ones, in built-in order
/// (§6.1, M8 spec §3.5); the warnings of one that isn't installed start `left <p> out: `. Then
/// `inspect` on each installed one's starter, read-only: an error leaves it out with
/// `init/not-ready`. An installed one without a starter gets
/// `init/no-starter`. With nothing left, the `claude-code` starter and `init/none-detected`,
/// naming `config_name`.
pub fn detect_starters(
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    dir: &Path,
    config_name: &str,
) -> Detected {
    let mut detected = Detected::default();
    let mut not_ready = Vec::new();
    let mut no_starter = Vec::new();
    for name in providers.builtins() {
        // A key for an account doesn't mean you want agents there (§6.1).
        if providers.api_service(&name).is_some() {
            continue;
        }
        let Ok(Some(provider)) = providers.resolve(&name) else {
            continue;
        };
        let mut detection = detect_on(provider.as_ref(), hosts, None);
        // A tool `detect` didn't find installed is left out, and its warnings say so.
        if !detection.installed {
            for d in &mut detection.diagnostics {
                d.message = format!("left {name} out: {}", d.message);
            }
        }
        detected.diagnostics.extend(detection.diagnostics);
        let Some(starter) = provider.starter() else {
            if detection.installed {
                no_starter.push(no_starter_warning(&name));
            }
            continue;
        };
        let ready = detection.installed
            && match first_error(provider.as_ref(), hosts, &starter, dir) {
                None => true,
                Some(error) => {
                    let mut d = Diagnostic::warning(
                        "init/not-ready",
                        format!("left {name} out: {}", error.message),
                    );
                    d.fix = error.fix;
                    not_ready.push(d);
                    false
                }
            };
        if ready {
            detected.agents.push(StarterAgent {
                name: String::new(),
                provider: name.clone(),
                starter,
                version: detection.version.clone(),
            });
        }
        detected.found.push(Found {
            provider: name,
            installed: detection.installed,
            version: detection.version,
            ready,
        });
    }
    detected.diagnostics.extend(not_ready);
    detected.diagnostics.extend(no_starter);
    if detected.agents.is_empty() {
        let starter = providers
            .resolve("claude-code")
            .ok()
            .flatten()
            .and_then(|p| p.starter())
            .unwrap_or_default();
        detected.agents.push(StarterAgent {
            name: String::new(),
            provider: "claude-code".into(),
            starter,
            version: None,
        });
        detected.diagnostics.push(
            Diagnostic::warning(
                "init/none-detected",
                format!("no agent tool ready on this machine, so {config_name} uses claude-code"),
            )
            .with_fix(format!(
                "install Claude Code, or change provider in {config_name}"
            )),
        );
    }
    names(&mut detected.agents);
    detected
}

/// `init/no-starter` (M8 spec §3.5) for an installed `provider` without a starter.
fn no_starter_warning(provider: &str) -> Diagnostic {
    Diagnostic::warning(
        "init/no-starter",
        format!(
            "{provider} is installed, but no starter agent for it passes plan without a warning yet"
        ),
    )
    .with_fix(format!(
        "add one by hand: escadre plan tells you which rights {provider} can enforce"
    ))
}

/// The first error `inspect` gives the starter, as `<provider>-assistant` (the name it gets when
/// several are written).
fn first_error(
    provider: &dyn Provider,
    hosts: &dyn Hosts,
    starter: &Starter,
    dir: &Path,
) -> Option<Diagnostic> {
    let name = format!("{}-assistant", provider.name());
    let spec = starter_spec(&name, provider.name(), starter, dir);
    let ctx = match hosts.context(None, &provider.env(), &provider.env_presence()) {
        Ok(ctx) => ctx,
        Err(error) => return Some(error.into_diagnostic("provider/failed")),
    };
    // Read-only like `detect`: `inspect` only looks, and here nothing has been asked to change.
    let fs = ReadOnlyFs::new(ctx.fs, provider.name(), "inspecting");
    let mut ctx = ctx.with_fs(&fs);
    // Nothing has applied a starter yet (M8 spec §2.5's first apply).
    ctx.state = Some(InspectState::default());
    match provider.inspect(&spec, &ctx) {
        Ok(found) => found.into_iter().find(Diagnostic::is_error),
        Err(error) => Some(error.into_diagnostic("provider/failed")),
    }
}

/// §6.4's `escadre.yaml` for `agents`.
pub fn starter_config(agents: &[StarterAgent]) -> String {
    let mut out = String::from("version: 1\n\nagents:\n");
    for agent in agents {
        out.push_str(&format!(
            "  {}:\n    provider: {}\n",
            agent.name, agent.provider
        ));
        if agent.starter.workspace {
            out.push_str(&format!("    workspace: ./agents/{}\n", agent.name));
        }
        if let Some(model) = &agent.starter.model {
            out.push_str(&format!("    model: {model}\n"));
        }
        out.push_str(&format!("    role: ./{STARTER_ROLE_PATH}\n"));
        let levels = [
            ("allow", &agent.starter.allow),
            ("ask", &agent.starter.ask),
            ("deny", &agent.starter.deny),
        ];
        if levels.iter().any(|(_, list)| !list.is_empty()) {
            out.push_str("    rights:\n");
            for (level, list) in levels.iter().filter(|(_, list)| !list.is_empty()) {
                out.push_str(&format!("      {level}: [{}]\n", list.join(", ")));
            }
        }
    }
    out
}

/// `init/exists` for the config file (`edit it`), then for each of `others` that exists
/// (`move it`), all relative to `dir`; `init/outside` or `init/dangling-link` for one that
/// doesn't exist but would be written through a link leading out of `dir` or to nothing.
pub fn existing(dir: &Path, config: &str, others: &[String]) -> Vec<Diagnostic> {
    std::iter::once((config, "edit"))
        .chain(others.iter().map(|f| (f.as_str(), "move")))
        .filter_map(|(file, verb)| {
            if std::fs::symlink_metadata(dir.join(file)).is_ok() {
                return Some(
                    Diagnostic::error("init/exists", format!("{file} already exists")).with_fix(
                        format!("{verb} it, or run escadre init in an empty directory"),
                    ),
                );
            }
            let (code, message) = link_in_the_way(dir, file)?;
            Some(
                Diagnostic::error(code, message)
                    .with_fix("remove the link, or run escadre init in an empty directory"),
            )
        })
        .collect()
}

/// The first directory of `file` (relative to `dir`) that `init` won't or can't write through,
/// as a code and a message: a link to somewhere outside `dir` (`init/outside`), or a link to
/// nothing (`init/dangling-link`).
fn link_in_the_way(dir: &Path, file: &str) -> Option<(&'static str, String)> {
    Some(match link_on_the_way(dir, file)? {
        (name, Link::Outside) => (
            "init/outside",
            format!("{name} leads outside this project, so init won't write {file} through it"),
        ),
        (name, Link::Dangling) => (
            "init/dangling-link",
            format!("{name} is a link to nothing, so init can't write {file} through it"),
        ),
    })
}

/// Why a command won't write through a link in a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// It leads outside the project.
    Outside,
    /// It leads to nothing.
    Dangling,
}

/// The first directory of `file` (relative to `dir`) that is a link a write mustn't go through,
/// named relative to `dir`: one leading outside `dir`, or to nothing, whose target is judged by
/// its path alone.
pub(crate) fn link_on_the_way(dir: &Path, file: &str) -> Option<(String, Link)> {
    let root = std::fs::canonicalize(dir).ok()?;
    let parent = Path::new(file).parent()?;
    let mut at = PathBuf::new();
    for part in parent.components() {
        at.push(part);
        let link = dir.join(&at);
        let meta = std::fs::symlink_metadata(&link).ok()?;
        if !meta.is_symlink() {
            continue;
        }
        let name = at.to_string_lossy().into_owned();
        let target = match std::fs::canonicalize(&link) {
            Ok(target) => target,
            Err(_) => {
                // Where it would lead, from the project's real path, without following anything.
                let written = std::fs::read_link(&link).ok()?;
                let from = root.join(&at);
                lexical(&from.parent().unwrap_or(&root).join(written))
            }
        };
        if !target.starts_with(&root) {
            return Some((name, Link::Outside));
        }
        if !target.exists() {
            return Some((name, Link::Dangling));
        }
    }
    None
}

/// `path` with `.` and `..` resolved by name.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `init/nested` when an `escadre.yaml` sits in a parent of `dir`, named relative to `dir`.
pub fn nested(dir: &Path) -> Option<Diagnostic> {
    let mut up = PathBuf::new();
    for parent in dir.ancestors().skip(1) {
        up.push("..");
        if parent.join("escadre.yaml").is_file() {
            let found = up.join("escadre.yaml").to_string_lossy().into_owned();
            return Some(
                Diagnostic::warning(
                    "init/nested",
                    format!("{found} also exists, and commands run here will use the new file"),
                )
                .with_fix(
                    "run escadre init there instead, unless you want a separate project here",
                ),
            );
        }
    }
    None
}

/// Creates each of `files` (path relative to `dir`, content) with `create_new`, in order, and
/// the directories they need, never through a link leading out of `dir`. On a failure, deletes
/// every file and directory it created, newest first, and fails with `init/failed` naming the
/// file, then an `init/left-behind` warning for each one it couldn't delete.
pub fn create_files(
    dir: &Path,
    files: &[(String, String)],
) -> std::result::Result<(), Vec<Diagnostic>> {
    let mut created: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for (relative, content) in files {
        if let Err(message) = create_file(dir, relative, content, &mut created, &mut dirs) {
            let mut found = vec![Diagnostic::error("init/failed", message)];
            found.extend(undo(dir, &created, &dirs));
            return Err(found);
        }
    }
    Ok(())
}

/// Creates `relative` and its missing directories, recording what it made in `created` and
/// `dirs`, even when it fails partway.
fn create_file(
    dir: &Path,
    relative: &str,
    content: &str,
    created: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
) -> std::result::Result<(), String> {
    if let Some((_, message)) = link_in_the_way(dir, relative) {
        return Err(message);
    }
    let path = dir.join(relative);
    create_parents(&path, dirs, || Ok(())).map_err(|e| format!("can't write {relative}: {e}"))?;
    create_new(&path, content, created).map_err(|e| match e.kind() {
        // It appeared since the check: still never overwritten.
        ErrorKind::AlreadyExists => format!("{relative} already exists"),
        _ => format!("can't write {relative}: {e}"),
    })
}

/// Deletes `created`, then `dirs`, newest first: an `init/left-behind` warning for each one that
/// stays, named relative to `dir`.
fn undo(dir: &Path, created: &[PathBuf], dirs: &[PathBuf]) -> Vec<Diagnostic> {
    remove_created(
        dir,
        created,
        dirs,
        || None,
        |name, error| {
            Diagnostic::warning(
                "init/left-behind",
                format!("couldn't remove {name}: {error}"),
            )
            .with_fix("remove it yourself before you rerun escadre init")
        },
    )
}

/// §6.5: one `✓` line per agent, padded like a plan, then where the files went.
pub fn render_init(agents: &[StarterAgent], config_name: &str, color: bool) -> String {
    let aw = agents
        .iter()
        .map(|a| a.name.chars().count())
        .max()
        .unwrap_or(0);
    let pw = agents
        .iter()
        .map(|a| a.provider.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::from("\n");
    for agent in agents {
        let line = format!(
            "  {} {:<aw$}  {:<pw$}  {}",
            green(color, "✓"),
            agent.name,
            agent.provider,
            agent.version.as_deref().unwrap_or_default()
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.push_str(&format!(
        "\n  Wrote {config_name} and {STARTER_ROLE_PATH}. Run escadre plan to see what they set up.\n"
    ));
    out
}

/// §6.6: the files copied from an example, in path order.
pub fn render_example(name: &str, files: &[String], color: bool) -> String {
    format!(
        "\n  {} Copied example {name}: {}\n\n  Run escadre plan to see what they set up.\n",
        green(color, "✓"),
        files.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn says_which_file_it_couldnt_remove() {
        let dir = tempfile::TempDir::new().unwrap();
        let roles = dir.path().join("roles");
        std::fs::create_dir(&roles).unwrap();
        let file = roles.join("assistant.md");
        std::fs::write(&file, "x\n").unwrap();
        // A file in a directory you can't write to can't be removed.
        std::fs::set_permissions(&roles, std::fs::Permissions::from_mode(0o500)).unwrap();
        let left = undo(
            dir.path(),
            std::slice::from_ref(&file),
            std::slice::from_ref(&roles),
        );
        std::fs::set_permissions(&roles, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(
            left[0]
                .message
                .starts_with("couldn't remove roles/assistant.md: "),
            "{left:?}"
        );
        assert!(
            left[1].message.starts_with("couldn't remove roles: "),
            "{left:?}"
        );
        assert_eq!(
            (
                left[0].code.as_str(),
                left[0].is_error(),
                left[0].fix.as_deref()
            ),
            (
                "init/left-behind",
                false,
                Some("remove it yourself before you rerun escadre init")
            )
        );
        assert!(file.is_file());
    }

    /// A provider without a starter whose `detect` always finds it installed.
    struct Installed;

    impl Provider for Installed {
        fn name(&self) -> &str {
            "api"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            Vec::new()
        }
        fn render(
            &self,
            _agent: &AgentSpec,
            _host: &escadre_provider::HostInfo,
        ) -> escadre_provider::Result<Vec<escadre_provider::Resource>> {
            Ok(Vec::new())
        }
        fn read(
            &self,
            _id: &str,
            _ctx: &escadre_provider::ProviderContext,
        ) -> escadre_provider::Result<Option<String>> {
            Ok(None)
        }
        fn write(
            &self,
            _resource: &escadre_provider::Resource,
            _ctx: &escadre_provider::ProviderContext,
        ) -> escadre_provider::Result<()> {
            unreachable!("init's detection never writes")
        }
        fn remove(
            &self,
            _id: &str,
            _ctx: &escadre_provider::ProviderContext,
        ) -> escadre_provider::Result<()> {
            unreachable!("init's detection never removes")
        }
        fn detect(&self, _ctx: &escadre_provider::DetectContext) -> escadre_provider::Detection {
            escadre_provider::Detection {
                installed: true,
                ..Default::default()
            }
        }
    }

    /// `Installed` as the one built-in, with an API service.
    struct ApiOnly;

    impl ProviderResolver for ApiOnly {
        fn builtins(&self) -> Vec<String> {
            vec!["api".into()]
        }
        fn resolve(
            &self,
            name: &str,
        ) -> escadre_provider::Result<Option<std::sync::Arc<dyn Provider>>> {
            let api: std::sync::Arc<dyn Provider> = std::sync::Arc::new(Installed);
            Ok((name == "api").then_some(api))
        }
        fn api_service(&self, provider: &str) -> Option<crate::api::ApiService> {
            (provider == "api").then_some(crate::api::ApiService {
                provider: "api",
                base_url: "http://127.0.0.1:9",
                base_url_env: "ESCADRE_TEST_BASE_URL",
                key_env: "ESCADRE_TEST_KEY",
                auth: crate::api::ApiAuth::Bearer,
                routes: &["/v1/agents"],
            })
        }
    }

    /// §6.1: a key for an account doesn't mean you want agents there, so a provider with an API
    /// service is never detected, even when its `detect` would say installed.
    #[test]
    fn never_detects_a_provider_with_an_api_service() {
        let fs = escadre_provider::testing::MemoryFs::new();
        let hosts = escadre_provider::ProviderContext {
            fs: &fs,
            home: "/home/test".into(),
            env: Default::default(),
            env_present: Default::default(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        };
        let detected = detect_starters(&ApiOnly, &hosts, Path::new("/project"), "escadre.yaml");
        let codes: Vec<&str> = detected
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect();
        assert_eq!(codes, ["init/none-detected"]);
        assert!(detected.found.is_empty(), "{:?}", detected.found);
    }
}
