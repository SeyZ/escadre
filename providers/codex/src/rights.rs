//! What Codex can enforce of an agent's rights (M3 spec §3, "Rights mapping"). Anything it can't
//! is a `check` error, never a silent downgrade.

use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, PathSegment, Right, Rights};

/// Where an agent lists a right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Allow,
    Ask,
    Deny,
    Unlisted,
}

pub fn level(rights: &Rights, right: &Right) -> Level {
    if rights.allow.contains(right) {
        Level::Allow
    } else if rights.ask.contains(right) {
        Level::Ask
    } else if rights.deny.contains(right) {
        Level::Deny
    } else {
        Level::Unlisted
    }
}

fn builtin(rights: &Rights, right: BuiltinRight) -> Level {
    level(rights, &Right::Builtin(right))
}

/// The canonical text of a right, as written in `escadre.yaml`.
pub fn text(right: &Right) -> String {
    match right {
        Right::Builtin(b) => b.as_str().to_string(),
        Right::Mcp { tool, name } => format!("{tool}.{name}"),
    }
}

/// The sandbox and approval settings the built-in rights turn into.
pub struct Sandbox {
    /// `approval_policy = "never"` (files.write denied), else `"on-request"`.
    pub never: bool,
    /// `sandbox_mode = "workspace-write"` (files.write allowed), else `"read-only"`.
    pub write: bool,
    /// `web_search = "live"` (web.search allowed), else `"disabled"`.
    pub search: bool,
    /// `[sandbox_workspace_write] network_access = true` (web.fetch allowed).
    pub network: bool,
    /// `[features] shell_tool = false` (shell denied).
    pub no_shell: bool,
}

pub fn sandbox(rights: &Rights) -> Sandbox {
    Sandbox {
        never: builtin(rights, BuiltinRight::FilesWrite) == Level::Deny,
        write: builtin(rights, BuiltinRight::FilesWrite) == Level::Allow,
        search: builtin(rights, BuiltinRight::WebSearch) == Level::Allow,
        network: builtin(rights, BuiltinRight::WebFetch) == Level::Allow,
        no_shell: builtin(rights, BuiltinRight::Shell) == Level::Deny,
    }
}

/// Rights Codex can't enforce, in rights order (allow, ask, deny), then the unlisted-shell warning.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let rights = &agent.rights;
    let at = |list: Option<&str>| {
        let mut path: Vec<PathSegment> = vec!["agents".into(), name.into(), "rights".into()];
        path.extend(list.map(PathSegment::from));
        path
    };
    let error = |code: &str, message: String, fix: String, list: &str| {
        Diagnostic::error(code, message)
            .with_fix(fix)
            .with_agent(name)
            .with_path(at(Some(list)))
    };
    let write = builtin(rights, BuiltinRight::FilesWrite);
    let mut found = Vec::new();
    for right in &rights.allow {
        if *right == Right::Builtin(BuiltinRight::WebFetch) && write != Level::Allow {
            found.push(error(
                "codex/fetch-needs-write",
                "codex can only allow web.fetch when files.write is allowed too".into(),
                "allow files.write, or move web.fetch to ask".into(),
                "allow",
            ));
        }
    }
    for right in &rights.ask {
        let r = text(right);
        match right {
            Right::Builtin(
                BuiltinRight::Shell | BuiltinRight::FilesRead | BuiltinRight::WebSearch,
            ) => found.push(error(
                "codex/cant-ask",
                format!("codex can't ask before {r}"),
                format!("move {r} to allow or deny"),
                "ask",
            )),
            // `approval_policy = "never"` has no one to ask.
            _ if write == Level::Deny => found.push(error(
                "codex/deny-write-with-ask",
                format!("codex can't deny files.write while asking before {r}"),
                format!("move {r} to allow or deny"),
                "ask",
            )),
            _ => {}
        }
    }
    for right in &rights.deny {
        match right {
            Right::Builtin(BuiltinRight::FilesRead) => found.push(error(
                "codex/cant-deny",
                "codex can't deny files.read".into(),
                "remove files.read from deny".into(),
                "deny",
            )),
            Right::Builtin(BuiltinRight::WebFetch) if write != Level::Deny => found.push(error(
                "codex/fetch-deny-needs-write-deny",
                "codex can only deny web.fetch when files.write is denied too".into(),
                "deny files.write, or move web.fetch to ask".into(),
                "deny",
            )),
            _ => {}
        }
    }
    if builtin(rights, BuiltinRight::Shell) == Level::Unlisted {
        found.push(
            Diagnostic::warning(
                "codex/shell-unlisted",
                "codex runs shell commands without asking, inside its sandbox",
            )
            .with_fix("add shell to allow or deny to make this explicit")
            .with_agent(name)
            .with_path(at(None)),
        );
    }
    found
}
