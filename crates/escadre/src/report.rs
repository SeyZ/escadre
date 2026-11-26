//! Where a command's output goes: M1's text (diagnostics on stderr, the rest on stdout), or with
//! `--json` one document on stdout when the command ends (M2 spec §6). Every string goes through
//! the masker first (M4 spec §2.4).

use std::cell::RefCell;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use escadre_core::shown::{self, Kind};
use escadre_core::{
    AgentAction, AgentChange, AgentStatus, ChangeReport, Columns, DriftItem, DriftKind, Found,
    LockInfo, OwnersLine, Plan, ShownLock, StatusLine, Summary, format_diagnostic, has_errors,
    render_apply_line, render_apply_summary, render_drift, render_hint, render_owners, render_plan,
    render_status, render_valid, shared_wording,
};
use escadre_core::{Preview, RightsChange, render_applied, render_import_hint, render_preview};
use escadre_provider::plugin::StderrSink;
use escadre_provider::{Diagnostic, ImportedSecret, Location, PathSegment, Unsupported};
use serde::Serialize;

use crate::mask::Masker;

pub struct Report {
    pub color: bool,
    json: Option<RefCell<Document>>,
    masker: Masker,
    /// Plugin stderr lines turned into `provider/stderr` warnings under `--json`. Only the
    /// plugins' reader threads and `finish` touch it, never across a call to a plugin.
    pending: Arc<Mutex<Vec<Diagnostic>>>,
    /// M9: the state is shared, on this remote (`shared_state`).
    shared: RefCell<Option<Shared>>,
}

/// Where the shared state lives, as diagnostics name it.
struct Shared {
    /// `state.remote` as written.
    remote: String,
    /// Where `state` sits in the config, for a diagnostic about the state that has no place yet.
    at: Location,
}

/// The `--json` document. Each optional part is there exactly when the text output would print it.
#[derive(Serialize)]
struct Document {
    version: u32,
    command: &'static str,
    /// M9: `plan --offline` documents only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    offline: bool,
    ok: bool,
    diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agents: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<Vec<AgentChange>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<Summary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    applied: Option<Vec<Applied>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    drift: Option<Vec<DriftItem>>,
    /// M7: `init` and `import --yes`, the files written relative to the config's directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    written: Option<Vec<String>>,
    /// M7: `init`.
    #[serde(skip_serializing_if = "Option::is_none")]
    detected: Option<Vec<JsonDetection>>,
    /// M7: `status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Vec<JsonStatus>>,
    /// M7: `import`.
    #[serde(skip_serializing_if = "Option::is_none")]
    candidates: Option<Vec<JsonCandidate>>,
    /// M7: `import`, the variables to set.
    #[serde(skip_serializing_if = "Option::is_none")]
    variables: Option<Vec<ImportedSecret>>,
    /// M7: `doctor`, every check.
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<Vec<JsonCheck>>,
    /// M9: `state unlock`, the lock it removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    unlocked: Option<ShownLock>,
    /// M9: `state push`, what it saved.
    #[serde(rename = "statePush", skip_serializing_if = "Option::is_none")]
    state_push: Option<StatePush>,
    /// M9: `owners`, its lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    owners: Option<Vec<OwnersLine>>,
}

/// What `state push` saved (M9 spec §7.10): the file as written on the command line, how many
/// agents it holds, and how many the state it replaced held (`null` when there was none).
#[derive(Serialize)]
struct StatePush {
    /// `null` when the text hides it (§4.2).
    file: Option<String>,
    agents: usize,
    previous: Option<usize>,
}

/// One candidate of `import` (M7 spec §11).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonCandidate {
    agent: String,
    provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    native: String,
    action: &'static str,
    /// `import --yes` wrote it.
    applied: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rights: Vec<RightsChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    listens: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    writes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    formatting: Vec<JsonFormatting>,
    /// Every reason, never cut short.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reasons: Vec<Unsupported>,
}

/// A formatting update of a candidate.
#[derive(Serialize)]
struct JsonFormatting {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<String>,
}

/// One line of `doctor` (M7 spec §11).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JsonCheck {
    /// `config`, `state`, `variables`, `ssh`, `provider` or `agents`.
    pub check: &'static str,
    /// `ok`, `warning`, `failed` or `skipped`.
    pub status: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// One agent's line of `status` (M7 spec §11).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonStatus {
    /// `null` for a name read from the state that isn't shown (DECISIONS 158).
    agent: Option<String>,
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    state: AgentStatus,
    /// Drifted and missing resources.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    resources: Vec<JsonDrift>,
}

/// One of those resources, read from the state: each value is `null` when it isn't shown.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonDrift {
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<Option<String>>,
    kind: DriftKind,
}

/// One provider as `init` found it (M7 spec §11).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonDetection {
    provider: String,
    installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    ready: bool,
}

/// A change `apply` or `destroy` completed.
#[derive(Serialize)]
struct Applied {
    agent: Option<String>,
    provider: Option<String>,
    action: AgentAction,
    /// The hint line's text after `→ `.
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
    /// The provider's note: the text after `→ ` of the line right under the `✓` line.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

/// Writes to stdout, ignoring a closed pipe.
fn stdout(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

impl Report {
    pub fn text(color: bool, masker: Masker) -> Report {
        Report {
            color,
            json: None,
            masker,
            pending: Arc::default(),
            shared: RefCell::new(None),
        }
    }

    /// No color, nothing on stderr, one document for `command` at the end.
    pub fn json(command: &'static str, masker: Masker) -> Report {
        let document = Document {
            version: 1,
            command,
            offline: false,
            ok: true,
            diagnostics: Vec::new(),
            agents: None,
            changes: None,
            summary: None,
            applied: None,
            drift: None,
            written: None,
            detected: None,
            status: None,
            candidates: None,
            variables: None,
            checks: None,
            unlocked: None,
            state_push: None,
            owners: None,
        };
        Report {
            color: false,
            json: Some(RefCell::new(document)),
            masker,
            pending: Arc::default(),
            shared: RefCell::new(None),
        }
    }

    /// Where plugins' stderr lines go, masked with every known value: stderr, or `provider/stderr`
    /// warnings with `--json`. It runs on each plugin's reader thread, so it never waits on
    /// anything a plugin call holds.
    pub fn plugin_stderr(&self) -> StderrSink {
        let masker = self.masker.clone();
        let pending = self.pending.clone();
        let json = self.json.is_some();
        Arc::new(move |line: &str| {
            let line = masker.apply_to_plugin_output(line);
            if json {
                let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
                pending.push(Diagnostic::warning("provider/stderr", line));
            } else {
                let mut stderr = std::io::stderr().lock();
                let _ = writeln!(stderr, "{line}");
            }
        })
    }

    pub fn is_json(&self) -> bool {
        self.json.is_some()
    }

    /// The command is `plan --offline`: its document says so (M9 spec §6.3).
    pub fn mark_offline(&self) {
        self.document(|d| d.offline = true);
    }

    fn document(&self, update: impl FnOnce(&mut Document)) {
        if let Some(document) = &self.json {
            update(&mut document.borrow_mut());
        }
    }

    /// Text without a place in the document: blank lines and prompt answers.
    pub fn out(&self, text: &str) {
        if self.json.is_some() {
            return;
        }
        stdout(&self.masker.apply(text));
    }

    /// The state lives on `remote` (M9 spec §4.3): from now on, every diagnostic that names
    /// `.escadre/state.json` names it as the git backend does (`shared_wording`), and one about
    /// the state (path `state`) without a place points at `at`, where `state` is in the config.
    pub fn shared_state(&self, remote: &str, at: Location) {
        *self.shared.borrow_mut() = Some(Shared {
            remote: remote.to_string(),
            at,
        });
    }

    /// `d` as the backend names the state.
    pub fn worded(&self, d: &Diagnostic) -> Diagnostic {
        let Some(shared) = &*self.shared.borrow() else {
            return d.clone();
        };
        let mut d = shared_wording(d.clone(), &shared.remote);
        if d.location.is_none() && d.path == [PathSegment::from("state")] {
            d.location = Some(shared.at.clone());
        }
        d
    }

    /// Each diagnostic on stderr, or into the document.
    pub fn diagnostics(&self, diagnostics: &[Diagnostic]) {
        let diagnostics: Vec<Diagnostic> = diagnostics.iter().map(|d| self.worded(d)).collect();
        if self.json.is_some() {
            self.document(|d| d.diagnostics.extend(diagnostics));
            return;
        }
        let mut stderr = std::io::stderr().lock();
        for d in &diagnostics {
            let line = self.masker.apply(&format_diagnostic(d, self.color));
            let _ = writeln!(stderr, "{line}");
        }
    }

    /// Reports `d` and returns exit code 1.
    pub fn fail(&self, d: Diagnostic) -> u8 {
        self.diagnostics(&[d]);
        1
    }

    /// `validate` succeeded for `agents`, in config order.
    pub fn valid(&self, config_name: &str, agents: Vec<String>) {
        self.out(&render_valid(config_name, agents.len(), self.color));
        self.document(|d| d.agents = Some(agents));
    }

    pub fn plan(&self, plan: &Plan, config_name: &str) {
        self.out(&render_plan(plan, self.color, config_name));
        self.document(|d| {
            d.changes = Some(plan.changes.clone());
            d.summary = Some(plan.summary());
        });
    }

    /// The changes are about to run.
    pub fn applying(&self) {
        self.out("\n");
        self.document(|d| d.applied = Some(Vec::new()));
    }

    /// The `✓` line, the provider's note (M6 spec §3.7), its hint for an agent with channels
    /// (M4 spec §6.6), then on stderr the warnings the change left.
    pub fn applied(&self, change: &AgentChange, columns: &Columns, after: &ChangeReport) {
        self.out(&format!(
            "{}\n",
            render_apply_line(change, columns, self.color)
        ));
        for line in after.note.iter().chain(&change.hint) {
            self.out(&format!("{}\n", render_hint(line, self.color)));
        }
        self.diagnostics(&after.warnings);
        self.document(|d| {
            // A destroy's agent and provider come from its state record.
            let recorded = change.action == AgentAction::Destroy;
            d.applied.get_or_insert_with(Vec::new).push(Applied {
                agent: match recorded {
                    true => shown::name_json(&change.agent),
                    false => Some(change.agent.clone()),
                },
                provider: match recorded {
                    true => shown::provider_json(&change.provider),
                    false => Some(change.provider.clone()),
                },
                action: change.action,
                hint: change.hint.clone(),
                note: after.note.clone(),
            })
        });
    }

    /// Every change of `plan` ran.
    pub fn done(&self, plan: &Plan) {
        self.out(&render_apply_summary(plan));
    }

    /// `init` wrote `written`, and found `found` (none for `--example`).
    pub fn init(&self, text: &str, written: Vec<String>, found: Option<&[Found]>) {
        self.out(text);
        self.document(|d| {
            d.written = Some(written);
            d.detected = found.map(|found| {
                found
                    .iter()
                    .map(|f| JsonDetection {
                        provider: f.provider.clone(),
                        installed: f.installed,
                        version: f.version.clone(),
                        ready: f.ready,
                    })
                    .collect()
            });
        });
    }

    /// `status`'s lines, with `location` naming the state when there's none (M9 spec §4.3).
    pub fn status(&self, lines: &[StatusLine], location: &str) {
        self.out(&render_status(lines, self.color, location));
        self.document(|d| {
            d.status = Some(
                lines
                    .iter()
                    .map(|l| JsonStatus {
                        // An agent only in state has its name and provider shown already.
                        agent: shown::named_json(Kind::Agent, &l.agent),
                        provider: shown::provider_json(&l.provider),
                        target: l.target.clone(),
                        state: l.state,
                        resources: l
                            .resources
                            .iter()
                            .map(|r| JsonDrift {
                                label: shown::name_json(&r.label),
                                host: r.host.as_deref().map(shown::name_json),
                                account: r.account.as_deref().map(shown::name_json),
                                kind: r.kind,
                            })
                            .collect(),
                    })
                    .collect(),
            )
        });
    }

    /// `import`'s preview, and its hint when `hint` (nothing is written and nothing failed).
    pub fn import_preview(&self, preview: &Preview, hint: bool) {
        let mut text = render_preview(preview, self.color);
        if hint {
            text.push_str(&render_import_hint(preview));
        }
        self.out(&text);
        let candidates = preview
            .candidates
            .iter()
            .map(|c| JsonCandidate {
                agent: c.name.clone(),
                provider: c.provider.clone(),
                target: c.target.clone(),
                native: c.native.clone(),
                action: c.action.as_str(),
                applied: false,
                rights: c.rights.clone(),
                listens: c.listens.clone(),
                writes: c.writes.clone(),
                formatting: c
                    .formatting
                    .iter()
                    .map(|f| JsonFormatting {
                        label: f.label.clone(),
                        host: f.host.clone(),
                    })
                    .collect(),
                reasons: c.reasons.clone(),
            })
            .collect();
        self.document(|d| {
            d.candidates = Some(candidates);
            d.variables = (!preview.variables.is_empty()).then(|| preview.variables.clone());
        });
    }

    /// What `import --yes` did, after the preview: `written` relative to the config's directory,
    /// in write order.
    pub fn import_applied(&self, preview: &Preview, written: Vec<String>) {
        self.out(&render_applied(preview, self.color));
        self.document(|d| {
            for c in d.candidates.iter_mut().flatten() {
                c.applied = matches!(c.action, "import" | "adopt");
            }
            d.written = Some(written);
        });
    }

    /// `doctor`'s report starts with an empty line.
    pub fn doctor_start(&self) {
        self.out("\n");
    }

    /// `✓`, green with color.
    fn check_mark(&self) -> &'static str {
        if self.color {
            "\x1b[32m✓\x1b[39m"
        } else {
            "✓"
        }
    }

    /// A check that didn't run: `  - <check>: <text>` (`-` dim).
    pub fn doctor_skip(&self, check: &str, text: &str) {
        let mark = if self.color { "\x1b[2m-\x1b[22m" } else { "-" };
        self.out(&format!("  {mark} {check}: {text}\n"));
    }

    /// A passing check: `  ✓ <text>` (`✓` green).
    pub fn doctor_pass(&self, text: &str) {
        self.out(&format!("  {} {text}\n", self.check_mark()));
    }

    /// `state unlock` removed `lock` (M9 spec §7.10): its line, and the record as `unlocked`,
    /// with only the values it can safely show (DECISIONS 134, 141).
    pub fn unlocked(&self, lock: &LockInfo) {
        let id = lock.lock_id().unwrap_or_default();
        self.out(&format!(
            "\n  {} Removed lock {id}, {}.\n",
            self.check_mark(),
            lock.taken()
        ));
        self.document(|d| d.unlocked = Some(lock.shown()));
    }

    /// `state push` saved `file` (as shown; `file_json` in `--json`), holding `agents` agents, as
    /// `location`, which held `previous` (M9 spec §7.10).
    pub fn state_pushed(
        &self,
        file: &str,
        file_json: Option<String>,
        agents: usize,
        previous: Option<usize>,
        location: &str,
    ) {
        self.out(&format!(
            "\n  {} Saved {file} as {location} ({}).\n",
            self.check_mark(),
            agent_count(agents)
        ));
        self.document(|d| {
            d.state_push = Some(StatePush {
                file: file_json,
                agents,
                previous,
            })
        });
    }

    /// A failure or a warning, on stdout right where its check found it (M7 spec §9.2), or in
    /// the document's `diagnostics`.
    pub fn doctor_found(&self, d: Diagnostic) {
        if self.json.is_some() {
            self.document(|doc| doc.diagnostics.push(d));
        } else {
            self.out(&format!("{}\n", format_diagnostic(&d, self.color)));
        }
    }

    /// The summary line, and every check in the document.
    pub fn doctor_end(&self, line: &str, checks: Vec<JsonCheck>) {
        self.out(&format!("\n  {line}\n"));
        self.document(|d| d.checks = Some(checks));
    }

    /// `owners`'s header and lines (M9 spec §8). Every value comes from the config or `--add`,
    /// never from the state, so each is printed as it is.
    pub fn owners(&self, lines: &[OwnersLine]) {
        self.out(&render_owners(lines));
        self.document(|d| d.owners = Some(lines.to_vec()));
    }

    pub fn drift(&self, items: &[DriftItem]) {
        self.out(&render_drift(items, self.color));
        self.document(|d| d.drift = Some(items.to_vec()));
    }

    /// Prints the document with `--json`, plugin stderr lines last, then returns `code`. Call it
    /// once every plugin has stopped, so their last lines are in.
    pub fn finish(self, code: u8) -> u8 {
        if let Some(document) = self.json {
            let mut document = document.into_inner();
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            document.diagnostics.append(&mut pending);
            document.ok = !has_errors(&document.diagnostics);
            // Strings, integers and booleans always serialize.
            let mut value = serde_json::to_value(&document).unwrap_or_default();
            mask_strings(&mut value, &self.masker);
            let json = serde_json::to_string_pretty(&value).unwrap_or_default();
            stdout(&format!("{json}\n"));
        }
        code
    }
}

/// Masks every string in `value`, never a key, so a value can't rewrite the document's shape.
fn mask_strings(value: &mut serde_json::Value, masker: &Masker) {
    match value {
        serde_json::Value::String(text) => *text = masker.apply(text),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| mask_strings(v, masker)),
        serde_json::Value::Object(fields) => {
            fields.values_mut().for_each(|v| mask_strings(v, masker))
        }
        _ => {}
    }
}

/// `1 agent`, `2 agents`.
pub fn agent_count(n: usize) -> String {
    match n {
        1 => "1 agent".into(),
        _ => format!("{n} agents"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use escadre_core::plan_columns;

    use super::*;

    #[test]
    fn puts_notes_in_applied_and_warnings_in_diagnostics_with_json() {
        let report = Report::json("apply", Masker::default());
        let change = AgentChange {
            agent: "researcher".into(),
            provider: "claude-managed-agents".into(),
            ..AgentChange::default()
        };
        let plan = Plan {
            changes: vec![change.clone()],
            ..Plan::default()
        };
        report.applying();
        let warning = Diagnostic::warning("claude-managed-agents/cleanup", "couldn't delete it");
        report.applied(
            &change,
            &plan_columns(&plan),
            &ChangeReport {
                note: Some("agent_test0001 (version 1)".into()),
                warnings: vec![warning.clone()],
            },
        );
        report.applied(&change, &plan_columns(&plan), &ChangeReport::default());
        let document = report.json.as_ref().unwrap().borrow();
        let applied = serde_json::to_value(document.applied.as_ref().unwrap()).unwrap();
        assert_eq!(
            applied,
            serde_json::json!([
                { "agent": "researcher", "provider": "claude-managed-agents", "action": "create", "note": "agent_test0001 (version 1)" },
                { "agent": "researcher", "provider": "claude-managed-agents", "action": "create" }
            ])
        );
        assert_eq!(document.diagnostics, [warning]);
    }

    #[test]
    fn turns_plugin_stderr_into_masked_warnings_with_json() {
        let masker = Masker::default();
        masker.add(&BTreeMap::from([(
            "SLACK_BOT_TOKEN".to_string(),
            "xoxb-canary-4f1d9c".to_string(),
        )]));
        let report = Report::json("plan", masker);
        let sink = report.plugin_stderr();
        sink("connecting with xoxb-canary-4f1d9c");
        assert_eq!(
            *report.pending.lock().unwrap(),
            [Diagnostic::warning(
                "provider/stderr",
                "connecting with ${SLACK_BOT_TOKEN}"
            )]
        );
    }
}
