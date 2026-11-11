use escadre_provider::{Diagnostic, Severity};

use crate::ansi::{cyan, dim, red, yellow};

/// M1 spec §4 rendering, with M2's host prefix (`agent on host: `), without a trailing newline.
pub fn format_diagnostic(d: &Diagnostic, color: bool) -> String {
    let symbol = match d.severity {
        Severity::Error => red(color, "✕"),
        Severity::Warning => yellow(color, "!"),
    };
    let mut out = format!("  {symbol} ");
    match (&d.agent, &d.host) {
        (Some(agent), Some(host)) => out.push_str(&format!("{agent} on {host}: ")),
        (Some(who), None) | (None, Some(who)) => out.push_str(&format!("{who}: ")),
        (None, None) => {}
    }
    out.push_str(&d.message);
    if let Some(at) = &d.location {
        out.push_str("  ");
        out.push_str(&dim(color, &format!("{}:{}:{}", at.file, at.line, at.col)));
    }
    if let Some(fix) = &d.fix {
        out.push_str("\n    ");
        out.push_str(&cyan(color, &format!("→ {fix}")));
    }
    out
}

pub fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(Diagnostic::is_error)
}
