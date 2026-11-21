//! A skill's front matter (M8 spec §2.7, §3.3): the YAML between a first line `---` and the next
//! `---` line of its `SKILL.md`, read with `saphyr-parser`, and §2.7's `<p>/skill-front-matter`
//! rows. No I/O: the skill's files are in `AgentSpec::skills`.

use saphyr_parser::{Event, Parser, ScalarStyle};

use crate::{AgentSpec, Diagnostic, PathSegment, SkillSpec};

/// What a skill's front matter says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillFrontMatter {
    /// `name`, when it's a string that isn't blank or null.
    pub name: Option<String>,
    /// `description`, likewise.
    pub description: Option<String>,
    /// The other top-level keys, in file order: a scalar as its text; a null, a list or a map as
    /// `""`.
    pub other: Vec<(String, String)>,
}

/// Why a skill's front matter can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontMatterProblem {
    /// No `SKILL.md`, or one that doesn't start with a `---` line closed by another.
    Missing,
    /// The YAML doesn't parse there, in lines and columns of `SKILL.md` (1-based).
    Invalid { line: usize, column: usize },
}

/// The YAML of `text`'s front matter and what follows it, when its first line is `---` and a
/// later line is `---` (as M1 strips a role's).
pub fn split_front_matter(text: &str) -> Option<(&str, &str)> {
    let yaml = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let mut end = 0;
    for line in yaml.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Some((&yaml[..end], &yaml[end + line.len()..]));
        }
        end += line.len();
    }
    None
}

/// The front matter of `skill`'s `SKILL.md`.
pub fn front_matter(skill: &SkillSpec) -> Result<SkillFrontMatter, FrontMatterProblem> {
    let skill_md = skill
        .files
        .iter()
        .find(|file| file.path == "SKILL.md")
        .ok_or(FrontMatterProblem::Missing)?;
    let (yaml, _) = split_front_matter(&skill_md.content).ok_or(FrontMatterProblem::Missing)?;
    let not_blank = |value: Option<String>| value.filter(|text| !text.trim().is_empty());
    let mut found = SkillFrontMatter::default();
    for (key, value) in top_level(yaml)? {
        match key.as_str() {
            "name" => found.name = not_blank(value),
            "description" => found.description = not_blank(value),
            _ => found.other.push((key, value.unwrap_or_default())),
        }
    }
    Ok(found)
}

/// Every top-level key of a mapping document, with its value when that's a scalar other than a
/// plain null. Another document gives no keys.
fn top_level(yaml: &str) -> Result<Vec<(String, Option<String>)>, FrontMatterProblem> {
    let mut events = Vec::new();
    for next in Parser::new_from_str(yaml) {
        match next {
            Ok((Event::StreamEnd, _)) => break,
            Ok((event, _)) => events.push(event),
            // YAML line 1 is line 2 of `SKILL.md`.
            Err(e) => {
                return Err(FrontMatterProblem::Invalid {
                    line: e.marker().line() + 1,
                    column: e.marker().col() + 1,
                });
            }
        }
    }
    let start = events
        .iter()
        .position(|e| !matches!(e, Event::StreamStart | Event::DocumentStart(_)));
    let Some(start) = start.filter(|&i| matches!(events[i], Event::MappingStart(..))) else {
        return Ok(Vec::new());
    };
    let mut pairs = Vec::new();
    let mut at = start + 1;
    while at < events.len() && !matches!(events[at], Event::MappingEnd) {
        let value_at = node_end(&events, at);
        let Some(value) = events.get(value_at) else {
            break;
        };
        if let Event::Scalar(key, ..) = &events[at] {
            let value = match value {
                Event::Scalar(text, ScalarStyle::Plain, ..)
                    if matches!(text.as_ref(), "" | "~" | "null" | "Null" | "NULL") =>
                {
                    None
                }
                Event::Scalar(text, ..) => Some(text.to_string()),
                _ => None,
            };
            pairs.push((key.to_string(), value));
        }
        at = node_end(&events, value_at);
    }
    Ok(pairs)
}

/// The index just past the YAML node whose events start at `events[start]`, as `saphyr-parser`
/// gives them: one event for a scalar or an alias, to the matching end for a sequence or a
/// mapping.
pub fn node_end(events: &[Event], start: usize) -> usize {
    let mut depth = 0usize;
    for (i, event) in events.iter().enumerate().skip(start) {
        match event {
            Event::SequenceStart(..) | Event::MappingStart(..) => depth += 1,
            Event::SequenceEnd | Event::MappingEnd => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return i + 1;
        }
    }
    events.len()
}

/// Whether a provider needs a skill's `name` to be its folder's (§2.7: `cursor`, `opencode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameRule {
    Any,
    Folder,
}

/// The `SKILL.md` of the agent's skill `index`, as `escadre.yaml` writes the skill's path
/// (`./skills/code-review/SKILL.md`). Without `AgentSpec::sources`, `./skills/<name>`.
pub fn skill_md(agent: &AgentSpec, index: usize) -> String {
    let written = match agent.sources.skills.get(index) {
        Some(path) => path.trim_end_matches('/').to_string(),
        None => format!(
            "./skills/{}",
            agent.skills.get(index).map_or("", |s| s.name.as_str())
        ),
    };
    format!("{written}/SKILL.md")
}

/// §2.7's `<p>/skill-front-matter` rows for every skill of `agent`, in skills order. No front
/// matter, or front matter that doesn't parse, is the skill's only row; otherwise, in the table's
/// order: no `name`, no `description`, then a `name` that isn't the folder's (with
/// `NameRule::Folder`), written as a JSON string.
pub fn check(provider: &str, agent: &AgentSpec, rule: NameRule) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for (i, skill) in agent.skills.iter().enumerate() {
        let md = skill_md(agent, i);
        let folder = &skill.name;
        let mut row = |message: String, fix: String| {
            found.push(
                Diagnostic::error(format!("{provider}/skill-front-matter"), message)
                    .with_fix(fix)
                    .with_agent(&agent.name)
                    .with_path(vec![
                        "agents".into(),
                        agent.name.as_str().into(),
                        "skills".into(),
                        PathSegment::Index(i),
                    ]),
            );
        };
        match front_matter(skill) {
            Err(FrontMatterProblem::Missing) => row(
                format!("{md} has no front matter, and {provider} needs its name and description"),
                format!("start it with front matter holding name: {folder} and a description"),
            ),
            Err(FrontMatterProblem::Invalid { line, column }) => row(
                format!("can't read the front matter of {md}: line {line}, column {column}"),
                "fix that line".into(),
            ),
            Ok(front) => {
                if front.name.is_none() {
                    row(
                        format!("{md} has no name in its front matter, and {provider} needs one"),
                        format!("add name: {folder} to its front matter"),
                    );
                }
                if front.description.is_none() {
                    row(
                        format!(
                            "{md} has no description in its front matter, and {provider} needs one"
                        ),
                        "add description: <one line> to its front matter".into(),
                    );
                }
                match front.name {
                    Some(name) if rule == NameRule::Folder && name != *folder => row(
                        format!(
                            "{md} is named {}, but {provider} needs the folder's name, \"{folder}\"",
                            serde_json::Value::from(name)
                        ),
                        format!("set name: {folder}"),
                    ),
                    _ => {}
                }
            }
        }
    }
    found
}
