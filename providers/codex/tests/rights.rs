use std::collections::BTreeMap;

use escadre_codex::Codex;
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, HostInfo, Provider, Right, Rights};

/// `name` as a right: a built-in, or `tool.name`.
fn right(name: &str) -> Right {
    BuiltinRight::from_name(name)
        .map(Right::Builtin)
        .unwrap_or_else(|| {
            let (tool, name) = name.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        })
}

fn agent(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    let list = |names: &[&str]| names.iter().map(|n| right(n)).collect();
    AgentSpec {
        name: "reviewer".into(),
        provider: "codex".into(),
        model: None,
        workspace: Some("/w".into()),
        role: "Review.\n".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights {
            allow: list(allow),
            ask: list(ask),
            deny: list(deny),
        },
        budget: None,
        ..Default::default()
    }
}

/// `.codex/config.toml` after its header line and the blank line.
fn config(agent: &AgentSpec) -> String {
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    };
    let resources = Codex.render(agent, &host).unwrap();
    resources[1]
        .content
        .strip_prefix("# Managed by Escadre. Edit escadre.yaml instead.\n\n")
        .unwrap()
        .to_string()
}

fn at(list: &str) -> Vec<escadre_provider::PathSegment> {
    let mut path = vec!["agents".into(), "reviewer".into(), "rights".into()];
    if !list.is_empty() {
        path.push(list.into());
    }
    path
}

fn error(code: &str, message: &str, fix: &str, list: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at(list))
}

#[test]
fn maps_each_built_in_right_to_codex_settings() {
    let cases = [
        (
            agent(&[], &[], &[]),
            "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n",
        ),
        (
            agent(
                &[
                    "shell",
                    "files.read",
                    "files.write",
                    "web.fetch",
                    "web.search",
                ],
                &[],
                &[],
            ),
            "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"workspace-write\"\nweb_search = \"live\"\n\n[sandbox_workspace_write]\nnetwork_access = true\n",
        ),
        (
            agent(&["shell"], &["files.write", "web.fetch"], &[]),
            "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n",
        ),
        (
            agent(
                &[],
                &[],
                &["shell", "files.write", "web.fetch", "web.search"],
            ),
            "approval_policy = \"never\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n\n[features]\nshell_tool = false\n",
        ),
    ];
    for (agent, expected) in cases {
        assert_eq!(config(&agent), expected, "{:?}", agent.rights);
    }
}

#[test]
fn pins_each_right_separately() {
    let cases = [
        (
            agent(&["files.write"], &[], &["shell"]),
            "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"workspace-write\"\nweb_search = \"disabled\"\n\n[sandbox_workspace_write]\nnetwork_access = false\n\n[features]\nshell_tool = false\n",
        ),
        (
            agent(&["shell"], &[], &["files.write"]),
            "approval_policy = \"never\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n",
        ),
        (
            agent(&["shell", "web.search"], &[], &[]),
            "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"live\"\n",
        ),
        (
            agent(&["shell", "files.write"], &["web.fetch"], &[]),
            "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"workspace-write\"\nweb_search = \"disabled\"\n\n[sandbox_workspace_write]\nnetwork_access = false\n",
        ),
    ];
    for (agent, expected) in cases {
        assert_eq!(config(&agent), expected, "{:?}", agent.rights);
    }
}

#[test]
fn accepts_every_level_codex_can_enforce() {
    for agent in [
        agent(
            &[
                "shell",
                "files.read",
                "files.write",
                "web.fetch",
                "web.search",
            ],
            &[],
            &[],
        ),
        agent(&["shell"], &["files.write", "web.fetch", "github.*"], &[]),
        agent(
            &["files.read"],
            &[],
            &["shell", "files.write", "web.fetch", "web.search"],
        ),
    ] {
        assert_eq!(Codex.check(&agent), vec![], "{:?}", agent.rights);
    }
}

#[test]
fn refuses_to_ask_before_shell_reads_or_searches() {
    assert_eq!(
        Codex.check(&agent(&[], &["shell", "files.read", "web.search"], &[])),
        ["shell", "files.read", "web.search"]
            .iter()
            .map(|r| error(
                "codex/cant-ask",
                &format!("codex can't ask before {r}"),
                &format!("move {r} to allow or deny"),
                "ask"
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn refuses_to_deny_reads() {
    assert_eq!(
        Codex.check(&agent(&["shell"], &[], &["files.read"])),
        vec![error(
            "codex/cant-deny",
            "codex can't deny files.read",
            "remove files.read from deny",
            "deny"
        )]
    );
}

#[test]
fn allows_fetching_only_with_writes_allowed() {
    for ask in [&[][..], &["files.write"][..]] {
        assert_eq!(
            Codex.check(&agent(&["shell", "web.fetch"], ask, &[])),
            vec![error(
                "codex/fetch-needs-write",
                "codex can only allow web.fetch when files.write is allowed too",
                "allow files.write, or move web.fetch to ask",
                "allow"
            )]
        );
    }
}

#[test]
fn denies_fetching_only_with_writes_denied() {
    assert_eq!(
        Codex.check(&agent(&["shell", "files.write"], &[], &["web.fetch"])),
        vec![error(
            "codex/fetch-deny-needs-write-deny",
            "codex can only deny web.fetch when files.write is denied too",
            "deny files.write, or move web.fetch to ask",
            "deny"
        )]
    );
}

#[test]
fn refuses_to_ask_anything_while_writes_are_denied() {
    assert_eq!(
        Codex.check(&agent(
            &[],
            &["web.fetch", "github.add_issue_comment", "shell"],
            &["files.write"]
        )),
        vec![
            error(
                "codex/deny-write-with-ask",
                "codex can't deny files.write while asking before web.fetch",
                "move web.fetch to allow or deny",
                "ask"
            ),
            error(
                "codex/deny-write-with-ask",
                "codex can't deny files.write while asking before github.add_issue_comment",
                "move github.add_issue_comment to allow or deny",
                "ask"
            ),
            error(
                "codex/cant-ask",
                "codex can't ask before shell",
                "move shell to allow or deny",
                "ask"
            ),
        ]
    );
}

#[test]
fn warns_when_shell_isnt_listed() {
    assert_eq!(
        Codex.check(&agent(&["files.read"], &[], &[])),
        vec![
            Diagnostic::warning(
                "codex/shell-unlisted",
                "codex runs shell commands without asking, inside its sandbox"
            )
            .with_fix("add shell to allow or deny to make this explicit")
            .with_agent("reviewer")
            .with_path(at(""))
        ]
    );
}

#[test]
fn reports_errors_in_rights_order_then_the_warning() {
    assert_eq!(
        Codex.check(&agent(&["web.fetch"], &["web.search"], &["files.read"])),
        vec![
            error(
                "codex/fetch-needs-write",
                "codex can only allow web.fetch when files.write is allowed too",
                "allow files.write, or move web.fetch to ask",
                "allow"
            ),
            error(
                "codex/cant-ask",
                "codex can't ask before web.search",
                "move web.search to allow or deny",
                "ask"
            ),
            error(
                "codex/cant-deny",
                "codex can't deny files.read",
                "remove files.read from deny",
                "deny"
            ),
            Diagnostic::warning(
                "codex/shell-unlisted",
                "codex runs shell commands without asking, inside its sandbox"
            )
            .with_fix("add shell to allow or deny to make this explicit")
            .with_agent("reviewer")
            .with_path(at(""))
        ]
    );
}

#[test]
fn denies_fetching_with_writes_asked_or_unlisted() {
    for ask in [&[][..], &["files.write"][..]] {
        assert_eq!(
            Codex.check(&agent(&["shell"], ask, &["web.fetch"])),
            vec![error(
                "codex/fetch-deny-needs-write-deny",
                "codex can only deny web.fetch when files.write is denied too",
                "deny files.write, or move web.fetch to ask",
                "deny"
            )]
        );
    }
}

#[test]
fn allows_fetching_with_writes_denied() {
    assert_eq!(
        Codex.check(&agent(&["shell", "web.fetch"], &[], &["files.write"])),
        vec![error(
            "codex/fetch-needs-write",
            "codex can only allow web.fetch when files.write is allowed too",
            "allow files.write, or move web.fetch to ask",
            "allow"
        )]
    );
}

#[test]
fn refuses_tool_wildcards_under_never() {
    assert_eq!(
        Codex.check(&agent(&["shell"], &["github.*"], &["files.write"])),
        vec![error(
            "codex/deny-write-with-ask",
            "codex can't deny files.write while asking before github.*",
            "move github.* to allow or deny",
            "ask"
        )]
    );
}
