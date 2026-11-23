//! `grok-build` through the whole conformance suite (M8 spec §11, which numbers the rules
//! differently): rules 1 to 6, 12 and 13 (with `variants` for every normal form row of §9.9, and
//! `list` given the case's workspace), 14 and 15, over §11's cases: the §2.8 agent, the minimal
//! agent, each cell of §9.4 that isn't an error on its own, every per-tool and `<tool>.*`
//! combination it allows, and variables in every field.

mod common;

use escadre_grok_build::GrokBuild;
use escadre_provider::testing::{Case, conformance_workspace};

use common::*;

/// The `github.* denied` case's `.grok/config.toml`, its keys and tables reordered, without the
/// header and the trailing newline.
const OFF_VARIANT: &str = "[mcp_servers.github]\nenabled = false\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\ncommand = \"npx\"\n\n[permission]\ndeny = [\"MCPTool(github__*)\"]";

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

/// A case for `reviewer` with `rights`, on `home` `/home/me`.
fn case(name: &str, allow: &[&str], ask: &[&str], deny: &[&str]) -> Case {
    Case::new(name, agent(allow, ask, deny)).on(host())
}

/// The same, with the one tool `github`.
fn github_case(name: &str, allow: &[&str], ask: &[&str], deny: &[&str]) -> Case {
    Case::new(name, with_tools(agent(allow, ask, deny), vec![github()])).on(host())
}

#[test]
fn passes_the_workspace_conformance_suite() {
    let gpr = "github.get_pull_request";
    let variables = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![
            stdio(
                "api",
                "${API_BIN}",
                &["--token", "${API_TOKEN}"],
                &[("API_KEY", "${API_KEY}")],
            ),
            http(
                "docs",
                "https://${DOCS_HOST}/mcp",
                &[("Authorization", "Bearer ${DOCS_TOKEN}")],
            ),
        ],
    );
    conformance_workspace(
        &GrokBuild,
        &[
            Case::new(
                "the section example: github and docs, a skill, allowed, asked and denied tools",
                example(),
            )
            .with_variant(id("AGENTS.md"), ROLE_VARIANT)
            .with_variant(id(".grok/config.toml"), CONFIG_VARIANT)
            .with_variant(
                id(".grok/config.toml"),
                config(&example()).unwrap().strip_prefix(HEADER).unwrap(),
            )
            .on(host()),
            case(
                "the minimal agent: files.read and web.search allowed",
                &["files.read", "web.search"],
                &[],
                &[],
            ),
            case(
                "web.search allowed, every other built-in unlisted",
                &["web.search"],
                &[],
                &[],
            ),
            case(
                "shell allowed with a bare Bash rule",
                &["shell", "web.search"],
                &[],
                &[],
            ),
            case(
                "files.write allowed with a bare Edit rule",
                &["files.write", "web.search"],
                &[],
                &[],
            ),
            case(
                "shell unlisted, the other built-ins grok-build can allow allowed",
                &["files.read", "files.write", "web.search"],
                &[],
                &[],
            ),
            case(
                "files.read unlisted, the other built-ins grok-build can allow allowed",
                &["shell", "files.write", "web.search"],
                &[],
                &[],
            ),
            case(
                "files.write unlisted, the other built-ins grok-build can allow allowed",
                &["shell", "files.read", "web.search"],
                &[],
                &[],
            ),
            case(
                "web.fetch unlisted, every built-in grok-build can allow allowed",
                &["shell", "files.read", "files.write", "web.search"],
                &[],
                &[],
            ),
            github_case("github.* allowed", &["web.search", "github.*"], &[], &[]),
            github_case("github.* asked", &["web.search"], &["github.*"], &[]),
            github_case(
                "github.* denied, so its server is off",
                &["web.search"],
                &[],
                &["github.*"],
            )
            .with_variant(id(".grok/config.toml"), OFF_VARIANT),
            github_case("github.* unlisted", &["web.search"], &[], &[]),
            github_case(
                "github.get_pull_request allowed, github.* unlisted",
                &["web.search", gpr],
                &[],
                &[],
            ),
            github_case(
                "github.get_pull_request asked, github.* unlisted",
                &["web.search"],
                &[gpr],
                &[],
            ),
            github_case(
                "github.get_pull_request denied, github.* unlisted",
                &["web.search"],
                &[],
                &[gpr],
            ),
            github_case(
                "github.get_pull_request allowed, github.* allowed",
                &["web.search", "github.*", gpr],
                &[],
                &[],
            ),
            github_case(
                "github.get_pull_request asked, github.* allowed",
                &["web.search", "github.*"],
                &[gpr],
                &[],
            ),
            github_case(
                "github.get_pull_request denied, github.* allowed",
                &["web.search", "github.*"],
                &[],
                &[gpr],
            ),
            github_case(
                "github.get_pull_request asked, github.* asked",
                &["web.search"],
                &["github.*", gpr],
                &[],
            ),
            github_case(
                "github.get_pull_request denied, github.* asked",
                &["web.search"],
                &["github.*"],
                &[gpr],
            ),
            github_case(
                "github.get_pull_request denied, github.* denied",
                &["web.search"],
                &[],
                &["github.*", gpr],
            ),
            Case::new(
                "variables in command, args, env, url and headers",
                variables,
            )
            .on(host()),
        ],
    );
}
