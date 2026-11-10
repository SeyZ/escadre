//! Where a command's output goes: M1's text (diagnostics on stderr, the rest on stdout), or with
//! `--json` one document on stdout when the command ends (M2 spec §6).

use std::cell::RefCell;
use std::io::Write;

use escadre_core::{
    AgentAction, AgentChange, Columns, DriftItem, Plan, Summary, format_diagnostic, has_errors,
    render_apply_line, render_apply_summary, render_drift, render_plan, render_valid,
};
use escadre_provider::Diagnostic;
use serde::Serialize;

pub struct Report {
    pub color: bool,
    json: Option<RefCell<Document>>,
}

/// The `--json` document. Each optional part is there exactly when the text output would print it.
#[derive(Serialize)]
struct Document {
    version: u32,
    command: &'static str,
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
}

/// A change `apply` or `destroy` completed.
#[derive(Serialize)]
struct Applied {
    agent: String,
    provider: String,
    action: AgentAction,
}

/// Writes to stdout, ignoring a closed pipe.
fn stdout(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

impl Report {
    pub fn text(color: bool) -> Report {
        Report { color, json: None }
    }

    /// No color, nothing on stderr, one document for `command` at the end.
    pub fn json(command: &'static str) -> Report {
        let document = Document {
            version: 1,
            command,
            ok: true,
            diagnostics: Vec::new(),
            agents: None,
            changes: None,
            summary: None,
            applied: None,
            drift: None,
        };
        Report {
            color: false,
            json: Some(RefCell::new(document)),
        }
    }

    pub fn is_json(&self) -> bool {
        self.json.is_some()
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
        stdout(text);
    }

    /// Each diagnostic on stderr, or into the document.
    pub fn diagnostics(&self, diagnostics: &[Diagnostic]) {
        if self.json.is_some() {
            self.document(|d| d.diagnostics.extend_from_slice(diagnostics));
            return;
        }
        let mut stderr = std::io::stderr().lock();
        for d in diagnostics {
            let _ = writeln!(stderr, "{}", format_diagnostic(d, self.color));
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

    pub fn applied(&self, change: &AgentChange, columns: &Columns) {
        self.out(&format!(
            "{}\n",
            render_apply_line(change, columns, self.color)
        ));
        self.document(|d| {
            d.applied.get_or_insert_with(Vec::new).push(Applied {
                agent: change.agent.clone(),
                provider: change.provider.clone(),
                action: change.action,
            })
        });
    }

    /// Every change of `plan` ran.
    pub fn done(&self, plan: &Plan) {
        self.out(&render_apply_summary(plan));
    }

    pub fn drift(&self, items: &[DriftItem]) {
        self.out(&render_drift(items, self.color));
        self.document(|d| d.drift = Some(items.to_vec()));
    }

    /// Prints the document with `--json`, then returns `code`.
    pub fn finish(self, code: u8) -> u8 {
        if let Some(document) = self.json {
            let mut document = document.into_inner();
            document.ok = !has_errors(&document.diagnostics);
            // Strings, integers and booleans always serialize.
            let json = serde_json::to_string_pretty(&document).unwrap_or_default();
            stdout(&format!("{json}\n"));
        }
        code
    }
}
