use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use escadre_provider::{
    AgentSpec, Budget, Diagnostic, HostInfo, PathSegment, Provider, Resource, Result, Rights,
    SkillFile, SkillSpec, ToolSpec,
};

use crate::grammar::{RESERVED_TOOL_NAMES, is_name, malformed_variable, parse_budget};
use crate::load::{LoadedConfig, RawAgent, RawTarget, RawTool, dotted};
use crate::paths::resolve_path;
use crate::rights::parse_right;
use crate::targets::{BadHost, Host, ResolvedTarget, parse_host};

/// Finds providers by name: built-ins first, then community providers.
pub trait ProviderResolver {
    /// The built-in names, listed in the `provider/unknown` fix.
    fn builtins(&self) -> Vec<String>;
    /// `Ok(None)` when no provider has this name.
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>>;
}

pub struct ResolvedAgent {
    /// For an agent on a target, `workspace` is as written (`/...` or `~/...`) until plan time.
    pub spec: AgentSpec,
    pub provider: Arc<dyn Provider>,
    /// `provider.render(&spec, host)` for a local agent, with this machine's `host`; empty for an
    /// agent on a target, which is rendered per host at plan time.
    pub resources: Vec<Resource>,
    /// The target the agent runs on; `None` for this machine.
    pub target: Option<ResolvedTarget>,
}

pub struct Resolution {
    /// Agents whose own checks passed, in config order.
    pub agents: Vec<ResolvedAgent>,
    /// Targets whose checks passed, in config order.
    pub targets: Vec<ResolvedTarget>,
    /// Any error here means the caller must stop.
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks the config and builds each agent's spec. `host` is this machine: `~/` expands against
/// its home, and local agents render for it.
pub fn resolve_config(
    config: &LoadedConfig,
    providers: &dyn ProviderResolver,
    host: &HostInfo,
) -> Resolution {
    let home = host.home.as_str();
    let mut resolver = Resolver {
        config,
        providers,
        home,
        host,
        diagnostics: Vec::new(),
        valid_tools: HashSet::new(),
        targets: Vec::new(),
        agents: Vec::new(),
    };
    resolver.resolve();
    Resolution {
        agents: resolver.agents,
        targets: resolver.targets,
        diagnostics: resolver.diagnostics,
    }
}

struct Resolver<'a> {
    config: &'a LoadedConfig,
    providers: &'a dyn ProviderResolver,
    home: &'a str,
    host: &'a HostInfo,
    diagnostics: Vec<Diagnostic>,
    valid_tools: HashSet<String>,
    targets: Vec<ResolvedTarget>,
    agents: Vec<ResolvedAgent>,
}

impl<'a> Resolver<'a> {
    /// Records `d` at `at`, with its location and, under `agents.<name>`, its agent.
    fn push(&mut self, d: Diagnostic, at: Vec<PathSegment>) {
        let location = self.config.locate(&at);
        let mut d = d.with_location(location);
        if let [PathSegment::Key(first), PathSegment::Key(agent), ..] = at.as_slice() {
            if first == "agents" && d.agent.is_none() {
                d.agent = Some(agent.clone());
            }
        }
        d.path = at;
        self.diagnostics.push(d);
    }

    fn resolve(&mut self) {
        for (name, target) in &self.config.raw.targets {
            if let Some(target) = self.target(name, target, self.home) {
                self.targets.push(target);
            }
        }
        self.resolve_tools();
        self.resolve_agents();
        self.check_duplicate_resources();
    }

    fn resolve_tools(&mut self) {
        if self.config.raw.tools.is_empty() {
            return;
        }
        for (name, tool) in &self.config.raw.tools {
            let path = vec!["tools".into(), name.clone().into()];
            if !is_name(name) {
                self.push(
                    Diagnostic::error(
                        "name/tool",
                        format!(
                            "tool name \"{}\" should use lowercase letters, digits and dashes",
                            name
                        ),
                    ),
                    path,
                );
                continue;
            }
            if RESERVED_TOOL_NAMES.contains(&name.as_str()) {
                self.push(
                    Diagnostic::error("name/reserved", format!("\"{}\" is a reserved name", name))
                        .with_fix("rename this tool"),
                    path,
                );
                continue;
            }
            if self.check_tool_transport(name, tool, &path) && self.check_tool_variables(name, tool)
            {
                self.valid_tools.insert(name.clone());
            }
        }
    }

    /// Checks one target; `None` when it has an error.
    fn target(&mut self, name: &str, raw: &RawTarget, home: &str) -> Option<ResolvedTarget> {
        let at = |segments: &[PathSegment]| {
            let mut p = vec!["targets".into(), name.into()];
            p.extend_from_slice(segments);
            p
        };
        if !is_name(name) {
            let message =
                format!("target name \"{name}\" should use lowercase letters, digits and dashes");
            self.push(Diagnostic::error("name/target", message), at(&[]));
            return None;
        }
        if name == "local" {
            let d = Diagnostic::error("name/reserved", "\"local\" is a reserved name")
                .with_fix("rename this target");
            self.push(d, at(&[]));
            return None;
        }
        let errors_before = self.diagnostics.len();
        if raw.hosts.is_empty() {
            let d = Diagnostic::error(
                "target/no-hosts",
                format!("target \"{name}\" needs at least one host"),
            );
            self.push(d, at(&[]));
        }
        let bad_port =
            || Diagnostic::error("target/bad-port", "port should be between 1 and 65535");
        let port = raw
            .port
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p >= 1);
        let bad_target_port = raw.port.is_some() && port.is_none();
        let identity = raw.identity.as_ref().map(|written| {
            resolve_path(written, &self.config.dir, home)
                .to_string_lossy()
                .into_owned()
        });
        let mut hosts: Vec<Host> = Vec::new();
        for (i, written) in raw.hosts.iter().enumerate() {
            let here = at(&["hosts".into(), i.into()]);
            let parsed = match parse_host(written) {
                Ok(parsed) => parsed,
                Err(BadHost::Malformed) => {
                    let d = Diagnostic::error(
                        "target/bad-host",
                        format!("\"{written}\" isn't a valid host"),
                    )
                    .with_fix("use host, user@host or user@host:port");
                    self.push(d, here);
                    continue;
                }
                Err(BadHost::Port) => {
                    self.push(bad_port(), here);
                    continue;
                }
            };
            let host = parsed.with_defaults(raw.user.as_deref(), port, identity.as_deref());
            // Entries that differ only by a part the target's defaults fill in reach the same account.
            let same = |h: &Host| (&h.host, &h.user, h.port) == (&host.host, &host.user, host.port);
            if hosts.iter().any(same) {
                let reached = Host::new(&host.host, host.user.as_deref(), host.port, None).key;
                let d = Diagnostic::error(
                    "target/duplicate-host",
                    format!("{reached} appears twice in target \"{name}\""),
                );
                self.push(d, here);
                continue;
            }
            // The host pool reaches a key through one connection, so every target that lists it
            // must give it the same user and port. A bad `port` is reported once, below.
            let differs =
                |h: &Host| h.user != host.user || h.port.unwrap_or(22) != host.port.unwrap_or(22);
            let conflict = self
                .targets
                .iter()
                .find(|t| {
                    !bad_target_port && t.hosts.iter().any(|h| h.key == host.key && differs(h))
                })
                .map(|t| t.name.clone());
            if let Some(earlier) = conflict {
                let d = Diagnostic::error(
                    "target/conflicting-host",
                    format!(
                        "{} is in targets {earlier} and {name} with different users or ports",
                        host.key
                    ),
                )
                .with_fix(format!(
                    "set the user and port on the host itself, e.g. deploy@{}:2222",
                    host.host
                ));
                self.push(d, here);
                continue;
            }
            hosts.push(host);
        }
        if bad_target_port {
            self.push(bad_port(), at(&["port".into()]));
        }
        if let (Some(written), Some(path)) = (&raw.identity, &identity) {
            if !Path::new(path).is_file() {
                let d = Diagnostic::error(
                    "target/identity-not-found",
                    format!("identity file not found: {written}"),
                );
                self.push(d, at(&["identity".into()]));
            }
        }
        (self.diagnostics.len() == errors_before).then(|| ResolvedTarget {
            name: name.to_string(),
            hosts,
        })
    }

    fn check_tool_transport(&mut self, name: &str, tool: &RawTool, path: &[PathSegment]) -> bool {
        let has_command = tool.command.is_some();
        let has_url = tool.url.is_some();
        if !has_command && !has_url {
            self.push(
                Diagnostic::error(
                    "tool/no-transport",
                    format!("tool \"{}\" needs a command or a url", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        if has_command && has_url {
            self.push(
                Diagnostic::error(
                    "tool/two-transports",
                    format!("tool \"{}\" can't have both a command and a url", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        if has_url && (tool.args.is_some() || tool.env.is_some()) {
            self.push(
                Diagnostic::error(
                    "tool/url-options",
                    format!("tool \"{}\" uses a url, so it can't have args or env", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        if has_command && tool.headers.is_some() {
            self.push(
                Diagnostic::error(
                    "tool/command-headers",
                    format!("tool \"{}\" uses a command, so it can't have headers", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        true
    }

    fn check_tool_variables(&mut self, name: &str, tool: &RawTool) -> bool {
        let mut check = |value: &str, path: Vec<PathSegment>| -> bool {
            if let Some(bad) = malformed_variable(value) {
                self.push(
                    Diagnostic::error(
                        "tool/bad-variable",
                        format!("malformed variable \"{}\" in {}", bad, dotted(&path, "")),
                    )
                    .with_fix("use ${NAME} with uppercase letters, digits and underscores"),
                    path,
                );
                return false;
            }
            true
        };
        let mut ok = true;
        if let Some(command) = &tool.command {
            ok &= check(command, vec!["tools".into(), name.into(), "command".into()]);
        }
        if let Some(args) = &tool.args {
            for (i, arg) in args.iter().enumerate() {
                ok &= check(
                    arg,
                    vec!["tools".into(), name.into(), "args".into(), i.into()],
                );
            }
        }
        if let Some(env) = &tool.env {
            for (key, value) in env {
                ok &= check(
                    value,
                    vec![
                        "tools".into(),
                        name.into(),
                        "env".into(),
                        key.clone().into(),
                    ],
                );
            }
        }
        if let Some(url) = &tool.url {
            ok &= check(url, vec!["tools".into(), name.into(), "url".into()]);
        }
        if let Some(headers) = &tool.headers {
            for (key, value) in headers {
                ok &= check(
                    value,
                    vec![
                        "tools".into(),
                        name.into(),
                        "headers".into(),
                        key.clone().into(),
                    ],
                );
            }
        }
        ok
    }

    fn resolve_agents(&mut self) {
        for (name, raw) in &self.config.raw.agents {
            let path = vec!["agents".into(), name.clone().into()];
            if !is_name(name) {
                self.push(
                    Diagnostic::error(
                        "name/agent",
                        format!(
                            "agent name \"{}\" should use lowercase letters, digits and dashes",
                            name
                        ),
                    ),
                    path,
                );
                continue;
            }
            if let Some(resolved) = self.resolve_agent(name, raw, &path) {
                self.agents.push(resolved);
            }
        }
    }

    fn resolve_agent(
        &mut self,
        name: &str,
        raw: &RawAgent,
        path: &[PathSegment],
    ) -> Option<ResolvedAgent> {
        let name_of_provider = official_name(&raw.provider, self.providers);
        // Other `@` names are never looked up: only official providers have one.
        let found = if name_of_provider.starts_with('@') {
            Ok(None)
        } else {
            self.providers.resolve(name_of_provider)
        };
        let provider = match found {
            Ok(Some(p)) => p,
            Ok(None) => {
                let builtins = self.providers.builtins().join(", ");
                self.push(
                    Diagnostic::error(
                        "provider/unknown",
                        format!("unknown provider \"{}\"", raw.provider),
                    )
                    .with_fix(format!("available providers: {}", builtins)),
                    [path, &["provider".into()]].concat(),
                );
                return None;
            }
            Err(e) => {
                self.push(
                    e.into_diagnostic("provider/failed"),
                    [path, &["provider".into()]].concat(),
                );
                return None;
            }
        };
        let target = match raw.on.as_deref() {
            None | Some("local") => None,
            Some(on) => match self.targets.iter().find(|t| t.name == on) {
                Some(target) => Some(target.clone()),
                // A target with errors was already reported.
                None if self.config.raw.targets.contains_key(on) => return None,
                None => {
                    let d = Diagnostic::error(
                        "target/undefined",
                        format!("target \"{on}\" isn't defined"),
                    )
                    .with_fix("add it under targets:");
                    self.push(d, [path, &["on".into()]].concat());
                    return None;
                }
            },
        };

        let role_path = resolve_path(&raw.role, &self.config.dir, self.home);
        let role = match std::fs::read_to_string(&role_path) {
            Ok(content) => content,
            Err(_) => {
                self.push(
                    Diagnostic::error(
                        "role/not-found",
                        format!("role file not found: {}", raw.role),
                    ),
                    [path, &["role".into()]].concat(),
                );
                return None;
            }
        };

        let mut agent_diagnostics = Vec::new();
        let skills = self.resolve_skills(&raw.skills, path, &mut agent_diagnostics);
        let tools = self.resolve_agent_tools(&raw.tools, path, &mut agent_diagnostics);
        let rights =
            self.resolve_rights(name, &raw.rights, &raw.tools, path, &mut agent_diagnostics);
        let budget = self.resolve_budget(&raw.budget, path, &mut agent_diagnostics);

        if let (Some(target), Some(workspace)) = (&target, &raw.workspace) {
            if !(workspace.starts_with('/') || workspace.starts_with("~/")) {
                let d = Diagnostic::error(
                    "target/relative-workspace",
                    format!(
                        "{name} runs on {}, so its workspace must start with / or ~/",
                        target.name
                    ),
                )
                .with_fix(format!("use workspace: ~/agents/{name}"));
                agent_diagnostics.push(d.with_path([path, &["workspace".into()]].concat()));
            }
        }

        if !agent_diagnostics.is_empty() {
            for d in agent_diagnostics {
                let path = d.path.clone();
                let mut d = d.with_agent(name);
                if d.location.is_none() {
                    d.location = Some(self.config.locate(&path));
                }
                self.diagnostics.push(d);
            }
            return None;
        }

        let workspace = if target.is_some() {
            // Expanded per host at plan time, against that host's home.
            raw.workspace.clone()
        } else {
            raw.workspace.as_ref().map(|w| {
                resolve_path(w, &self.config.dir, self.home)
                    .to_string_lossy()
                    .into_owned()
            })
        };

        let spec = AgentSpec {
            name: name.to_string(),
            provider: name_of_provider.to_string(),
            model: raw.model.clone(),
            workspace,
            role: strip_front_matter(&role).to_string(),
            skills,
            tools,
            rights,
            budget,
            ..AgentSpec::default()
        };

        let check_diagnostics = provider.check(&spec);
        for mut d in check_diagnostics {
            if d.agent.is_none() {
                d.agent = Some(name.to_string());
            }
            if d.path.is_empty() {
                self.diagnostics.push(d);
            } else {
                let path = d.path.clone();
                self.push(d, path);
            }
        }

        if self
            .diagnostics
            .iter()
            .any(|d| d.agent.as_deref() == Some(name) && d.is_error())
        {
            return None;
        }

        if target.is_some() {
            return Some(ResolvedAgent {
                spec,
                provider,
                resources: Vec::new(),
                target,
            });
        }

        // Like every context, the host a local agent renders for holds only the declared variables.
        let declared = provider.env();
        let local = HostInfo {
            home: self.host.home.clone(),
            env: self
                .host
                .env
                .iter()
                .filter(|(key, _)| declared.contains(key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        };
        let resources = match provider.render(&spec, &local) {
            Ok(r) => r,
            Err(e) => {
                self.push(e.into_diagnostic("provider/failed"), path.to_vec());
                return None;
            }
        };

        Some(ResolvedAgent {
            spec,
            provider,
            resources,
            target: None,
        })
    }
}

/// The short name of an official provider written in its long form, `@escadre/<name>`, so state
/// and output always use `<name>`. Any other name as written.
fn official_name<'a>(written: &'a str, providers: &dyn ProviderResolver) -> &'a str {
    match written.strip_prefix("@escadre/") {
        Some(short) if providers.builtins().iter().any(|b| b == short) => short,
        _ => written,
    }
}

impl<'a> Resolver<'a> {
    fn resolve_skills(
        &self,
        skills: &[String],
        path: &[PathSegment],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Vec<SkillSpec> {
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for (i, written) in skills.iter().enumerate() {
            let skill_path = [path, &["skills".into(), i.into()]].concat();
            let dir = resolve_path(written, &self.config.dir, self.home);
            let name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            if !dir.join("SKILL.md").exists() {
                diagnostics.push(
                    Diagnostic::error("skill/no-skill-md", format!("{} has no SKILL.md", written))
                        .with_path(skill_path.clone())
                        .with_location(self.config.locate(&skill_path)),
                );
                continue;
            }
            if !seen.insert(name.clone()) {
                diagnostics.push(
                    Diagnostic::error(
                        "skill/duplicate",
                        format!("two skills are named \"{}\"", name),
                    )
                    .with_path(skill_path.clone())
                    .with_location(self.config.locate(&skill_path)),
                );
                continue;
            }
            let error = match read_skill(&dir) {
                Ok(files) => {
                    result.push(SkillSpec { name, files });
                    continue;
                }
                Err(SkillError::NotText(relative)) => Diagnostic::error(
                    "skill/not-text",
                    format!("{}/{} isn't a text file", written, relative),
                ),
                Err(SkillError::Unreadable(relative, reason)) => {
                    let shown = if relative.is_empty() {
                        written.clone()
                    } else {
                        format!("{written}/{relative}")
                    };
                    Diagnostic::error("skill/unreadable", format!("can't read {shown}: {reason}"))
                }
            };
            diagnostics.push(
                error
                    .with_path(skill_path.clone())
                    .with_location(self.config.locate(&skill_path)),
            );
        }
        result
    }

    fn resolve_agent_tools(
        &self,
        tools: &[String],
        path: &[PathSegment],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Vec<ToolSpec> {
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for (i, name) in tools.iter().enumerate() {
            let tool_path = [path, &["tools".into(), i.into()]].concat();
            if !self.config.raw.tools.contains_key(name) {
                diagnostics.push(
                    Diagnostic::error("tool/undefined", format!("tool \"{}\" isn't defined", name))
                        .with_fix("add it under tools:")
                        .with_path(tool_path.clone())
                        .with_location(self.config.locate(&tool_path)),
                );
                continue;
            }
            if !self.valid_tools.contains(name) {
                continue;
            }
            if seen.contains(name) {
                // Duplicate tool in the same agent - ignore silently
                continue;
            }
            seen.insert(name.clone());
            let tool = &self.config.raw.tools[name];
            if let Some(command) = &tool.command {
                result.push(ToolSpec::Stdio {
                    name: name.clone(),
                    command: command.clone(),
                    args: tool.args.clone().unwrap_or_default(),
                    env: tool.env.clone().unwrap_or_default(),
                });
            } else if let Some(url) = &tool.url {
                result.push(ToolSpec::Http {
                    name: name.clone(),
                    url: url.clone(),
                    headers: tool.headers.clone().unwrap_or_default(),
                });
            }
        }
        result
    }

    fn resolve_rights(
        &self,
        agent: &str,
        rights: &crate::load::RawRights,
        tools: &[String],
        path: &[PathSegment],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Rights {
        let mut result = Rights::default();
        let mut first_level: HashMap<String, &str> = HashMap::new();

        for (level_name, level_rights, output) in [
            ("allow", &rights.allow, &mut result.allow),
            ("ask", &rights.ask, &mut result.ask),
            ("deny", &rights.deny, &mut result.deny),
        ] {
            for (i, s) in level_rights.iter().enumerate() {
                let right_path = [path, &["rights".into(), level_name.into(), i.into()]].concat();
                if let Some(first) = first_level.get(s.as_str()) {
                    if *first == level_name {
                        // Duplicate in same level - ignore silently
                        continue;
                    } else {
                        // Conflict across levels
                        diagnostics.push(
                            Diagnostic::error(
                                "right/conflict",
                                format!("\"{}\" is in both {} and {}", s, first, level_name),
                            )
                            .with_fix("keep it in one list")
                            .with_path(right_path.clone())
                            .with_location(self.config.locate(&right_path)),
                        );
                        continue;
                    }
                }
                first_level.insert(s.clone(), level_name);
                let Some(right) = parse_right(s) else {
                    diagnostics.push(
                        Diagnostic::error("right/invalid", format!("\"{}\" isn't a valid right", s))
                            .with_fix("use shell, files.read, files.write, web.fetch, web.search, or tool.name")
                            .with_path(right_path.clone())
                            .with_location(self.config.locate(&right_path)),
                    );
                    continue;
                };
                if let escadre_provider::Right::Mcp { tool, .. } = &right {
                    if !tools.contains(tool) {
                        diagnostics.push(
                            Diagnostic::error(
                                "right/missing-tool",
                                format!("right \"{}\" needs tool \"{}\"", s, tool),
                            )
                            .with_fix(format!("add {} to agents.{}.tools", tool, agent))
                            .with_path(right_path.clone())
                            .with_location(self.config.locate(&right_path)),
                        );
                        continue;
                    }
                }
                output.push(right);
            }
        }
        result
    }

    fn resolve_budget(
        &self,
        budget: &Option<String>,
        path: &[PathSegment],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Option<Budget> {
        let Some(budget_str) = budget else {
            return None;
        };
        match parse_budget(budget_str) {
            Some(amount) => Some(Budget {
                amount,
                currency: "usd".to_string(),
                period: "month".to_string(),
            }),
            None => {
                diagnostics.push(
                    Diagnostic::error("budget/format", "budget should look like 50usd/month")
                        .with_path([path, &["budget".into()]].concat())
                        .with_location(self.config.locate(&[path, &["budget".into()]].concat())),
                );
                None
            }
        }
    }

    fn check_duplicate_resources(&mut self) {
        let mut seen: HashMap<String, (String, String)> = HashMap::new();
        for agent in &self.agents {
            for resource in &agent.resources {
                if let Some((first_agent, first_label)) = seen.get(&resource.id) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "resource/duplicate",
                            format!(
                                "{} and {} both write {}",
                                first_agent, agent.spec.name, first_label
                            ),
                        )
                        .with_fix("give each agent its own workspace"),
                    );
                    return;
                }
                seen.insert(
                    resource.id.clone(),
                    (agent.spec.name.clone(), resource.label.clone()),
                );
            }
        }
    }
}

/// Removes a leading `---` … `---` block.
pub fn strip_front_matter(content: &str) -> &str {
    let Some(rest) = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    else {
        return content;
    };
    let mut offset = content.len() - rest.len();
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return &content[offset..];
        }
    }
    content
}

/// Why a skill can't be loaded. Paths are relative to the skill directory.
enum SkillError {
    /// A file that isn't UTF-8.
    NotText(String),
    /// A file or directory that can't be read; `""` is the skill directory itself.
    Unreadable(String, std::io::Error),
}

/// Every file under `dir`, posix paths relative to it, sorted. Hidden entries (`.git`, `.DS_Store`)
/// and symlinks are skipped at every level.
fn read_skill(dir: &Path) -> std::result::Result<Vec<SkillFile>, SkillError> {
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn walk(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<SkillFile>,
) -> std::result::Result<(), SkillError> {
    let unreadable = |e| SkillError::Unreadable(prefix.to_string(), e);
    for entry in std::fs::read_dir(dir).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry
            .file_type()
            .map_err(|e| SkillError::Unreadable(relative.clone(), e))?;
        if kind.is_dir() {
            walk(&entry.path(), &relative, files)?;
        } else if kind.is_file() {
            let bytes = std::fs::read(entry.path())
                .map_err(|e| SkillError::Unreadable(relative.clone(), e))?;
            let content =
                String::from_utf8(bytes).map_err(|_| SkillError::NotText(relative.clone()))?;
            files.push(SkillFile {
                path: relative,
                content,
            });
        }
    }
    Ok(())
}
