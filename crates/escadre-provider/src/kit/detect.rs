//! What every provider's `detect` shares (M7 spec §5): find the binary, run `--version` through
//! the probe, and the warnings for a home without a binary or a binary without a version.

use crate::kit::import::looks_secret;
pub use crate::kit::paths::tilde;
use crate::{DetectContext, Detection, Diagnostic, Error, Severity, VersionOutput};

/// How a provider's tool shows up on a placement.
pub struct Tool<'a> {
    /// The provider, the prefix of every code.
    pub provider: &'a str,
    /// The executable `which` looks for.
    pub binary: &'a str,
    /// The tool's home or config file: `<p>/not-on-path` when it exists without the binary. A
    /// relative one is never looked at, so nothing resolves against the current directory; a
    /// provider whose home variable is relative says so with [`Tool::detect_with_relative_home`].
    pub home: Option<&'a str>,
    /// The version in a `--version` line, if it has one.
    pub version: fn(&str) -> Option<String>,
}

impl Tool<'_> {
    /// `installed` when the binary is found; the version only from an exit-0 line.
    pub fn detect(&self, ctx: &DetectContext) -> Detection {
        self.detect_naming(ctx, None)
    }

    /// [`Tool::detect`] for a home the variable `var` locates: [`Tool::missing`] names it
    /// through `var` when its path looks like it holds a secret (DECISIONS 118, 120 (a)).
    pub fn detect_naming(&self, ctx: &DetectContext, var: Option<&str>) -> Detection {
        match ctx.probe.which(self.binary) {
            Ok(Some(path)) => self.run(ctx, &path),
            Ok(None) => self.missing(ctx, var),
            Err(error) => failed(error),
        }
    }

    /// `detect` when the provider's home variable isn't an absolute path, so its home is never
    /// looked at: without the binary, `skipped` (the provider's `<p>/relative-home`) says why
    /// there's no `<p>/not-on-path` check, as a warning. A binary found skips nothing.
    pub fn detect_with_relative_home(&self, ctx: &DetectContext, skipped: Diagnostic) -> Detection {
        match ctx.probe.which(self.binary) {
            Ok(Some(path)) => self.run(ctx, &path),
            Ok(None) => warned(skipped),
            Err(error) => failed(error),
        }
    }

    /// No binary: a warning when its home exists. With `var`, the variable that locates the
    /// home, a path that looks like it holds a secret reads `the folder <var> names` instead
    /// (DECISIONS 118, 120 (a)); without one, the path is shown as it is.
    pub fn missing(&self, ctx: &DetectContext, var: Option<&str>) -> Detection {
        let Some(home) = self.home.filter(|home| home.starts_with('/')) else {
            return Detection::default();
        };
        match self.home_exists(ctx, var) {
            Ok(true) => Detection {
                diagnostics: vec![
                    Diagnostic::warning(
                        format!("{}/not-on-path", self.provider),
                        format!(
                            "{} exists, but {} isn't on PATH",
                            shown(ctx, home, var),
                            self.binary
                        ),
                    )
                    .with_fix("add its directory to PATH"),
                ],
                ..Detection::default()
            },
            Ok(false) => Detection::default(),
            Err(failed) => failed,
        }
    }

    /// Whether the home exists (false without one). A failed check is [`failed`]'s warning,
    /// or `can't check the folder <var> names` when `var` locates a home whose path looks like
    /// it holds a secret, since the error quotes the path (DECISIONS 120 (a)).
    pub fn home_exists(
        &self,
        ctx: &DetectContext,
        var: Option<&str>,
    ) -> std::result::Result<bool, Detection> {
        let Some(home) = self.home else {
            return Ok(false);
        };
        ctx.host.fs.exists(home).map_err(|error| {
            let diagnostic = error.into_diagnostic("provider/failed");
            match var {
                Some(var) if looks_secret(&tilde(home, &ctx.host.home)) => {
                    warned(Diagnostic::warning(
                        diagnostic.code,
                        format!("can't check the folder {var} names"),
                    ))
                }
                _ => warned(diagnostic),
            }
        })
    }

    /// Installed at `path`: its version, or `<p>/version`. The line is cleaned again first
    /// (§3.1), so a version never carries a control character, whatever probe gave it.
    pub fn run(&self, ctx: &DetectContext, path: &str) -> Detection {
        let output = match ctx.probe.version(path) {
            Ok(output) => output,
            Err(error) => return failed(error),
        };
        let version = match &output {
            VersionOutput::Line(line) => {
                VersionOutput::clean(line).and_then(|l| (self.version)(&l))
            }
            _ => None,
        };
        if version.is_some() {
            return Detection {
                installed: true,
                version,
                diagnostics: Vec::new(),
            };
        }
        let why = match output {
            VersionOutput::Line(_) | VersionOutput::Exited(0) => "it printed none".to_string(),
            VersionOutput::Exited(code) => format!("it exited {code}"),
            VersionOutput::TimedOut => "it didn't answer within 5 seconds".to_string(),
        };
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    format!("{}/version", self.provider),
                    format!("{} --version gave no version ({why})", self.binary),
                )
                .with_fix(
                    "if a version manager installed it, its shim may need your home directory; Escadre runs it without one",
                ),
            ],
        }
    }
}

/// `home` as a row shows it: through `var`, the variable that locates it, when its path looks
/// like it holds a secret (DECISIONS 118, 120 (a)); else as it is, `~` for the home.
fn shown(ctx: &DetectContext, home: &str, var: Option<&str>) -> String {
    let path = tilde(home, &ctx.host.home);
    match var {
        Some(var) if looks_secret(&path) => format!("the folder {var} names"),
        _ => path,
    }
}

/// A failed probe or read: a warning with the error's code (`ssh/unreachable`), not installed.
pub fn failed(error: Error) -> Detection {
    warned(error.into_diagnostic("provider/failed"))
}

/// Not installed, with `diagnostic` as a warning.
fn warned(diagnostic: Diagnostic) -> Detection {
    Detection {
        installed: false,
        version: None,
        diagnostics: vec![Diagnostic {
            severity: Severity::Warning,
            ..diagnostic
        }],
    }
}

/// The first `/\d+(\.\d+)+/` in `line`: `OpenClaw 2026.11.2 (abc1234)` gives `2026.11.2`.
pub fn dotted_version(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let digits = |from: usize| {
        from + bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut start = 0;
    while start < bytes.len() {
        if !bytes[start].is_ascii_digit() {
            start += 1;
            continue;
        }
        let mut end = digits(start);
        let first = end;
        while bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            end = digits(end + 1);
        }
        if end > first {
            return Some(line[start..end].to_string());
        }
        start = end;
    }
    None
}
