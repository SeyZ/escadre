use escadre_core::{format_diagnostic, has_errors};
use escadre_provider::{Diagnostic, Location};

fn needs_workspace() -> Diagnostic {
    Diagnostic::error(
        "claude-code/needs-workspace",
        "claude-code needs a workspace",
    )
    .with_agent("reviewer")
    .with_fix("add workspace: ./agents/reviewer")
    .with_location(Location {
        file: "escadre.yaml".into(),
        line: 4,
        col: 5,
    })
}

#[test]
fn formats_an_error_with_agent_location_and_fix() {
    assert_eq!(
        format_diagnostic(&needs_workspace(), false),
        "  ✕ reviewer: claude-code needs a workspace  escadre.yaml:4:5\n    → add workspace: ./agents/reviewer"
    );
}

#[test]
fn colors_the_symbol_location_and_fix() {
    assert_eq!(
        format_diagnostic(&needs_workspace(), true),
        "  \x1b[31m✕\x1b[39m reviewer: claude-code needs a workspace  \x1b[2mescadre.yaml:4:5\x1b[22m\n    \x1b[36m→ add workspace: ./agents/reviewer\x1b[39m"
    );
    assert_eq!(
        format_diagnostic(&Diagnostic::warning("x/y", "careful"), true),
        "  \x1b[33m!\x1b[39m careful"
    );
}

#[test]
fn formats_a_bare_warning() {
    assert_eq!(
        format_diagnostic(&Diagnostic::warning("x/y", "careful"), false),
        "  ! careful"
    );
}

#[test]
fn detects_errors() {
    assert!(!has_errors(&[Diagnostic::warning("x/y", "w")]));
    assert!(has_errors(&[
        Diagnostic::warning("x/y", "w"),
        Diagnostic::error("x/y", "e")
    ]));
}

#[test]
fn names_the_agent_and_the_host() {
    let boom = || Diagnostic::error("x/y", "boom");
    let line = |d: Diagnostic| format_diagnostic(&d, false);
    assert_eq!(
        line(boom().with_agent("reviewer").with_host("ci-1.internal")),
        "  ✕ reviewer on ci-1.internal: boom"
    );
    assert_eq!(
        line(boom().with_host("ci-1.internal")),
        "  ✕ ci-1.internal: boom"
    );
    assert_eq!(line(boom().with_agent("reviewer")), "  ✕ reviewer: boom");
    assert_eq!(
        format_diagnostic(
            &Diagnostic::warning("x/y", "careful")
                .with_agent("reviewer")
                .with_host("ci-2.internal")
                .with_fix("look")
                .with_location(Location {
                    file: "escadre.yaml".into(),
                    line: 2,
                    col: 3
                }),
            false
        ),
        "  ! reviewer on ci-2.internal: careful  escadre.yaml:2:3\n    → look"
    );
}
