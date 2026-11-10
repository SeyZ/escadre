use escadre_provider::{Diagnostic, Severity};

use crate::ansi::{cyan, dim, red, yellow};

/// `  ✕ agent: message  file:line:col`, then `    → fix` on its own line, without a trailing newline.
pub fn format_diagnostic(d: &Diagnostic, color: bool) -> String {
    let symbol = match d.severity {
        Severity::Error => red(color, "✕"),
        Severity::Warning => yellow(color, "!"),
    };
    let mut out = format!("  {symbol} ");
    if let Some(agent) = &d.agent {
        out.push_str(agent);
        out.push_str(": ");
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
