//! Normal forms, for `import` only (M7 spec §3.5, §4): `AGENTS.md` follows the instruction rule;
//! keys already read as M4's canonical text, so they stay as they are.

use escadre_openclaw::OpenClaw;
use escadre_provider::testing::{Case, conformance};
use escadre_provider::{AgentSpec, Provider};

fn agent() -> AgentSpec {
    AgentSpec {
        name: "support".into(),
        provider: "openclaw".into(),
        workspace: Some("/home/test/agents/support".into()),
        role: "Answer support questions.\n".into(),
        ..AgentSpec::default()
    }
}

#[test]
fn passes_rule_12_with_a_variant_per_row() {
    conformance(
        &OpenClaw,
        &[Case::new("support", agent())
            .with_variant(
                "file:/home/test/agents/support/AGENTS.md",
                "Answer support questions.\n\n",
            )
            .with_variant(
                "file:/home/test/agents/support/AGENTS.md",
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\nAnswer support questions.",
            )],
    );
    let rendered =
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n";
    let crlf = rendered.replace('\n', "\r\n");
    assert_ne!(
        OpenClaw
            .normalize("file:/home/test/agents/support/AGENTS.md", &crlf)
            .unwrap(),
        rendered,
        "CRLF stays a difference"
    );
    let key = "file:/home/test/.openclaw/openclaw.json#/agents/entries/support";
    assert_eq!(
        OpenClaw.normalize(key, "{ \"a\": 1 }").unwrap(),
        "{ \"a\": 1 }"
    );
}
