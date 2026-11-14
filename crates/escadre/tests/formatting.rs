//! M1 compatibility (M7 spec §13, §15, DECISIONS 18): a managed file rewritten with only its
//! formatting changed is still `changed outside Escadre` in `plan` and `drift`, exactly as in M1
//! to M5. Only `import` compares normal forms.

mod common;

use common::project_with;

/// Applies `agent` (whose role is `./reviewer.md`), rewrites `file` (relative to the project, or
/// to the home with `~/`) with `rewrite`, then checks `plan` and `drift`.
fn still_drifts(provider: &str, agent: &str, file: &str, label: &str, rewrite: fn(&str) -> String) {
    let p = project_with(&format!("agents:\n  reviewer:\n{agent}"));
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let path = match file.strip_prefix("~/") {
        Some(rest) => p.home.path().join(rest),
        None => p.path(file),
    };
    let before = std::fs::read_to_string(&path).unwrap();
    let after = rewrite(&before);
    assert_ne!(after, before);
    std::fs::write(&path, after).unwrap();
    let pw = provider.len();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout(format!(
            "\n  ~ reviewer  {provider:<pw$}  update\n      ~ {label}  (changed outside Escadre)\n\n  1 to update\n"
        ));
    p.escadre()
        .arg("drift")
        .assert()
        .code(2)
        .stdout(format!(
            "\n  ~ reviewer  {label}  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
}

fn without_header(text: &str) -> String {
    text.replace(
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n",
        "",
    )
}

#[test]
fn still_reports_a_reformatted_file_as_changed_outside_escadre() {
    still_drifts(
        "claude-code",
        "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n",
        "ws/CLAUDE.md",
        "CLAUDE.md",
        without_header,
    );
    still_drifts(
        "claude-code",
        "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n",
        "ws/.claude/settings.json",
        ".claude/settings.json",
        |text| {
            let value: serde_json::Value = serde_json::from_str(text).unwrap();
            serde_json::to_string(&value).unwrap()
        },
    );
    still_drifts(
        "codex",
        "    provider: codex\n    workspace: ./ws\n    role: ./reviewer.md\n",
        "ws/.codex/config.toml",
        ".codex/config.toml",
        |text| text.replace(" = ", "=").replace("# Managed", "#  Managed"),
    );
    still_drifts(
        "openclaw",
        "    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n",
        "ws/AGENTS.md",
        "AGENTS.md",
        without_header,
    );
    still_drifts(
        "hermes",
        "    provider: hermes\n    role: ./reviewer.md\n",
        "~/.hermes/profiles/reviewer/SOUL.md",
        "~/.hermes/profiles/reviewer/SOUL.md",
        without_header,
    );
}
