//! What `import` finds for `pi` (M8 spec §7.9): Pi keeps no list of its workspaces, so each
//! `--path` directory holding `AGENTS.md` or `.pi/` is a candidate, turned back into an agent
//! from the files Escadre writes there. Read only. A file that can't be read blocks its own
//! workspace only (DECISIONS 73 R17).

use escadre_provider::kit::diagnostics::missing_role;
use escadre_provider::kit::import::{agent_name, instruction_body, read_or_row};
use escadre_provider::kit::paths::{join, tilde};
use escadre_provider::kit::rights;
use escadre_provider::kit::walk::skills;
use escadre_provider::{ImportedAgent, ListContext, Right};

use crate::model::{self, SERVERS, SETTINGS};

/// The agents in the `--path` directories, each absolute directory once, in the order given.
/// Never fails: what can't be read is a row on its workspace.
pub fn list(ctx: &ListContext) -> Vec<ImportedAgent> {
    let fs = ctx.host.fs;
    let mut seen: Vec<&str> = Vec::new();
    let mut agents = Vec::new();
    for path in &ctx.paths {
        let w = path.trim_end_matches('/');
        if !w.starts_with('/') || seen.contains(&w) {
            continue;
        }
        seen.push(w);
        // An error means it may be there: the reads below say what they couldn't read.
        let has = |name: &str| fs.exists(&join(w, name)).unwrap_or(true);
        if has("AGENTS.md") || has(".pi") {
            agents.push(agent(ctx, w));
        }
    }
    agents
}

/// The agent whose workspace is `w`, with every reason it can't be imported.
fn agent(ctx: &ListContext, w: &str) -> ImportedAgent {
    let fs = ctx.host.fs;
    let mut a = ImportedAgent {
        name: agent_name(w.rsplit('/').next().unwrap_or(w)),
        identity: w.to_string(),
        native: tilde(w, &ctx.host.home),
        name_is_native: false,
        workspace: Some(w.to_string()),
        ..ImportedAgent::default()
    };
    let mut rows = Vec::new();
    match read_or_row(fs, w, "AGENTS.md", &mut a.files, &mut rows) {
        Some(Some(text)) => a.role = instruction_body(&text).to_string(),
        Some(None) => rows.push(missing_role("AGENTS.md")),
        None => {}
    }
    for label in [SETTINGS, SERVERS] {
        let Some(Some(text)) = read_or_row(fs, w, label, &mut a.files, &mut rows) else {
            continue;
        };
        let found = match label {
            SETTINGS => model::settings(&text),
            _ => model::servers(&text),
        };
        a.model = a.model.or(found.model);
        a.tools.extend(found.tools);
        let texts = |list: &[Right]| list.iter().map(rights::text).collect::<Vec<_>>();
        a.rights.allow.extend(texts(&found.rights.allow));
        a.rights.deny.extend(texts(&found.rights.deny));
        rows.extend(found.rows);
        a.warnings.extend(found.warnings);
    }
    let found = skills(fs, &join(w, ".pi/skills"), ".pi/skills");
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    a.unsupported = rows;
    a
}
