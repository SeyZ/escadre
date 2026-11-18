//! `cursor` through the conformance suite and rules 14 and 15 (M8 spec §11): the §5.3 example
//! with a variant per normal form row (rule 12), a minimal agent, each cell of §5.4 that isn't
//! an error, every per-tool and `<tool>.*` combination §5.4 allows, and tools with variables in
//! every field. Rule 13 lists each case back from its workspace, with `paths = [W]`, except
//! those with `github.*` denied, which can't come back by design (DECISIONS 103).

use std::collections::BTreeMap;

use escadre_cursor::Cursor;
use escadre_provider::testing::{Case, conformance_workspace};
use escadre_provider::{
    AgentSpec, BuiltinRight, HostInfo, Right, Rights, SkillFile, SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;

const W: &str = "/home/me/agents/reviewer";

/// `shell`, `files.read`, or `tool.name`.
fn right(text: &str) -> Right {
    BuiltinRight::from_name(text)
        .map(Right::Builtin)
        .unwrap_or_else(|| {
            let (tool, name) = text.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        })
}

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn github() -> ToolSpec {
    ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        env: map(&[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")]),
    }
}

fn docs() -> ToolSpec {
    ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/mcp".into(),
        headers: map(&[("Authorization", "Bearer ${DOCS_TOKEN}")]),
    }
}

/// `reviewer` with only a workspace and a role.
fn minimal() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "cursor".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        ..AgentSpec::default()
    }
}

/// `reviewer` with the tools `github` and `docs` and these rights.
fn with_rights(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    let list = |texts: &[&str]| texts.iter().map(|t| right(t)).collect();
    AgentSpec {
        tools: vec![github(), docs()],
        rights: Rights {
            allow: list(allow),
            ask: list(ask),
            deny: list(deny),
        },
        ..minimal()
    }
}

/// §2.8's `reviewer` with §5.3's tools and rights.
fn example() -> AgentSpec {
    AgentSpec {
        skills: vec![SkillSpec {
            name: "code-review".into(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content: "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff.\n".into(),
            }],
        }],
        sources: Sources {
            workspace: Some("~/agents/reviewer".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec!["./skills/code-review".into()],
        },
        ..with_rights(
            &["web.fetch", "github.get_pull_request"],
            &["github.add_issue_comment"],
            &["github.merge_pull_request"],
        )
    }
}

fn id(file: &str) -> String {
    format!("file:{W}/{file}")
}

/// §5.3's `.cursor/cli.json` with its keys reordered, tabs, and no trailing newline.
const CLI_JSON: &str = "{\"permissions\":{\n\t\"deny\": [\"Mcp(github:merge_pull_request)\"],\n\t\"allow\": [\"WebFetch(*)\", \"Mcp(github:get_pull_request)\"]}}";

/// §5.3's `.cursor/mcp.json` with each server's keys reordered, four spaces, github's `type`
/// left out, and no trailing newline.
const MCP_JSON: &str = r#"{
    "mcpServers": {
        "github": {
            "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${env:GITHUB_TOKEN}" },
            "args": ["-y", "@modelcontextprotocol/server-github"],
            "command": "npx"
        },
        "docs": {
            "headers": { "Authorization": "Bearer ${env:DOCS_TOKEN}" },
            "url": "https://mcp.example.com/mcp"
        }
    }
}"#;

#[test]
fn passes_the_conformance_suite_and_keeps_every_file_in_the_workspace() {
    let mut cases = vec![
        // Rule 12's variants, one per normal form row of §5.9.
        Case::new("the §5.3 example", example())
            .with_variant(id("AGENTS.md"), "You review pull requests.")
            .with_variant(
                id("AGENTS.md"),
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\nYou review pull requests.\n\n",
            )
            .with_variant(id(".cursor/cli.json"), CLI_JSON)
            .with_variant(id(".cursor/mcp.json"), MCP_JSON),
        Case::new("a minimal agent", minimal()).with_variant(
            id(".cursor/cli.json"),
            "{ \"permissions\": { \"deny\": [], \"allow\": [] } }",
        ),
    ];
    // Each cell of §5.4 that isn't an error, on its own.
    for (name, allow, ask, deny) in [
        ("shell allowed", &["shell"][..], &[][..], &[][..]),
        ("shell asked", &[], &["shell"], &[]),
        ("files.read allowed", &["files.read"], &[], &[]),
        ("files.write allowed", &["files.write"], &[], &[]),
        ("web.fetch allowed", &["web.fetch"], &[], &[]),
        ("web.fetch asked", &[], &["web.fetch"], &[]),
        ("web.fetch denied", &[], &[], &["web.fetch"]),
        (
            "github.get_pull_request allowed",
            &["github.get_pull_request"],
            &[],
            &[],
        ),
        (
            "github.get_pull_request asked",
            &[],
            &["github.get_pull_request"],
            &[],
        ),
        (
            "github.get_pull_request denied",
            &[],
            &[],
            &["github.get_pull_request"],
        ),
        ("github.* allowed", &["github.*"], &[], &[]),
        ("github.* asked", &[], &["github.*"], &[]),
        (
            "github.* denied, its server left out",
            &[],
            &[],
            &["github.*"],
        ),
        // The unlisted column: the other built-ins listed where they can be.
        (
            "shell unlisted",
            &["files.read", "files.write", "web.fetch"],
            &[],
            &[],
        ),
        (
            "files.read unlisted",
            &["shell", "files.write", "web.fetch"],
            &[],
            &[],
        ),
        (
            "files.write unlisted",
            &["shell", "files.read", "web.fetch"],
            &[],
            &[],
        ),
        (
            "web.fetch unlisted",
            &["shell", "files.read", "files.write"],
            &[],
            &[],
        ),
        (
            "web.search unlisted",
            &["shell", "files.read", "files.write", "web.fetch"],
            &[],
            &[],
        ),
        ("github.* unlisted", &["docs.*"], &[], &[]),
        (
            "github.get_pull_request unlisted under github.* denied",
            &[],
            &[],
            &["github.*"],
        ),
        // The per-tool and `<tool>.*` combinations §5.4 allows.
        (
            "a tool allowed under github.* allowed",
            &["github.*", "github.get_pull_request"],
            &[],
            &[],
        ),
        (
            "a tool denied under github.* allowed",
            &["github.*"],
            &[],
            &["github.merge_pull_request"],
        ),
        (
            "a tool allowed under github.* asked",
            &["github.get_pull_request"],
            &["github.*"],
            &[],
        ),
        (
            "a tool asked under github.* asked",
            &[],
            &["github.*", "github.add_issue_comment"],
            &[],
        ),
        (
            "a tool denied under github.* asked",
            &[],
            &["github.*"],
            &["github.merge_pull_request"],
        ),
        (
            "a tool denied under github.* denied",
            &[],
            &[],
            &["github.*", "github.merge_pull_request"],
        ),
    ] {
        let case = Case::new(name, with_rights(allow, ask, deny));
        // Rule 13 can't list these back by design (DECISIONS 103): render writes `github.*`
        // denied as `Mcp(github:*)` and leaves github out of mcp.json, so import can't give the
        // tool back, and `list` blocks the agent with its own row instead of a right the core
        // would refuse. `refuses_an_mcp_rule_whose_server_mcp_json_doesn_t_define` pins it.
        cases.push(match deny.contains(&"github.*") {
            true => case.unlisted(),
            false => case,
        });
    }
    cases.push(Case::new(
        "tools with variables in every field",
        AgentSpec {
            tools: vec![
                ToolSpec::Stdio {
                    name: "github".into(),
                    command: "${NODE_BIN}/npx".into(),
                    args: vec!["--token=${GITHUB_TOKEN}".into()],
                    env: map(&[("GITHUB_TOKEN", "${GITHUB_TOKEN}")]),
                },
                ToolSpec::Http {
                    name: "docs".into(),
                    url: "https://${DOCS_HOST}/mcp".into(),
                    headers: map(&[("Authorization", "Bearer ${DOCS_TOKEN}")]),
                },
            ],
            ..minimal()
        },
    ));
    cases.push(Case::new(
        "skills with nested files",
        AgentSpec {
            skills: vec![SkillSpec {
                name: "code-review".into(),
                files: vec![
                    SkillFile {
                        path: "SKILL.md".into(),
                        content: "---\nname: code-review\ndescription: Review.\n---\n".into(),
                    },
                    SkillFile {
                        path: "scripts/run.sh".into(),
                        content: "echo hi\n".into(),
                    },
                ],
            }],
            ..minimal()
        },
    ));
    cases.push(
        Case::new("cursor's config directories set on the host", example()).on(HostInfo {
            home: "/home/me".into(),
            env: BTreeMap::from([
                ("CURSOR_CONFIG_DIR".to_string(), "/opt/cursor".to_string()),
                (
                    "XDG_CONFIG_HOME".to_string(),
                    "/home/me/.config".to_string(),
                ),
            ]),
        }),
    );
    conformance_workspace(&Cursor, &cases);
}
