//! `write` and `remove` (M6 spec §5.7): skills first, then one create or one versioned update
//! with only the members that differ, then the old skills go.

use escadre_provider::http::Method;
use escadre_provider::{
    Diagnostic, Error, ProviderContext, Resource, Result, SkillFile, SkillSpec, Upload,
};
use serde_json::{Map, Value, json};

use crate::P;
use crate::account::{Listing, Purpose, has_id, is_id, message_of, send, sorted_json, unreadable};
use crate::document::MEMBERS;
use crate::projection::project;
use crate::skills::{hash, multipart, uploadable};

/// The hash `label` (`escadre:<agent>/<skill>@sha256-<h>`) names, and the files of that skill in
/// `uploads`. They must be the files `render` gave for it: names it can upload, hashing to `<h>`.
/// So `multipart` only ever gets them, and an upload always holds what its label says.
fn files_of<'a>(agent: &str, label: &'a str, uploads: &[Upload]) -> Result<(&'a str, Vec<Upload>)> {
    let (name, h) = label
        .strip_prefix(&format!("escadre:{agent}/"))
        .and_then(|rest| rest.rsplit_once("@sha256-"))
        .ok_or_else(|| Error::Message(format!("{label} isn't a skill of {agent}")))?;
    let prefix = format!("{name}/");
    let files: Vec<Upload> = uploads
        .iter()
        .filter(|u| u.path.starts_with(&prefix))
        .cloned()
        .collect();
    let skill = SkillSpec {
        name: name.into(),
        files: files
            .iter()
            .map(|f| SkillFile {
                path: f.path[prefix.len()..].into(),
                content: f.content.clone(),
            })
            .collect(),
    };
    if !files.iter().all(|f| uploadable(&f.path)) || hash(&skill) != h {
        return Err(Error::Message(format!("{label} doesn't match its files")));
    }
    Ok((h, files))
}

/// The ids of the custom skills `references` point at.
fn skill_ids<'a>(references: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    references
        .into_iter()
        .filter_map(|r| r["skill_id"].as_str().map(str::to_string))
        .collect()
}

/// `id` for a path, or `unreadable`: an id a listing holds can be anything (`is_id`).
fn path_id(id: &Value) -> Result<&str> {
    id.as_str()
        .filter(|id| is_id(id))
        .ok_or_else(|| unreadable(200))
}

/// The listed things of `agent` that `write` and `remove` may put in a path (the tagged agent,
/// and each `escadre:<agent>/` skill), refused before anything is sent if an id can't go there.
fn ours<'a>(agent: &str, listing: &'a Listing) -> Result<Option<&'a Value>> {
    let live = listing.agent(agent)?;
    if let Some(live) = live {
        path_id(&live["id"])?;
    }
    for skill in listing.skills.iter().filter(|s| is_ours(agent, s)) {
        path_id(&skill["id"])?;
    }
    Ok(live)
}

/// Whether `skill` is one of `agent`'s: its label starts with `escadre:<agent>/`.
fn is_ours(agent: &str, skill: &Value) -> bool {
    let prefix = format!("escadre:{agent}/");
    skill["display_name"]
        .as_str()
        .is_some_and(|label| label.starts_with(&prefix))
}

/// The members of the document of M6 spec §5.3, exactly: `<label> isn't an agent document` without
/// one, or with any other, which `write` would send as it is (a `metadata` could untag the agent).
pub fn document_of(resource: &Resource) -> Result<Map<String, Value>> {
    let refused =
        |why: &str| Error::Message(format!("{} isn't an agent document: {why}", resource.label));
    let document: Value =
        serde_json::from_str(&resource.content).map_err(|e| refused(&e.to_string()))?;
    let Value::Object(document) = document else {
        return Err(refused("it isn't an object"));
    };
    if let Some(member) = MEMBERS.iter().find(|m| !document.contains_key(**m)) {
        return Err(refused(&format!("it has no {member}")));
    }
    match document.keys().find(|k| !MEMBERS.contains(&k.as_str())) {
        Some(other) => Err(refused(&format!("it shouldn't have {other}"))),
        None => Ok(document),
    }
}

/// The agent a create or an update answered, as Escadre keeps it: with an id, its tag, a version
/// and its skills, which cleanup relies on. Anything else is `unreadable`, and nothing is deleted.
fn saved_agent(agent: &str, saved: Value) -> Result<Value> {
    let kept = has_id(&saved)
        && saved["metadata"]["escadre_agent"].as_str() == Some(agent)
        && saved["version"].as_u64().is_some_and(|v| v >= 1)
        && saved["skills"].is_array();
    match kept {
        true => Ok(saved),
        false => Err(unreadable(200)),
    }
}

/// The fix of a `cleanup` warning after a write: the next apply that writes the agent deletes it.
fn tried_again(_id: &str) -> String {
    "delete it in the account; the next apply tries again".into()
}

/// Deletes every listed skill of `agent` that `keep` doesn't hold and no live agent in the
/// listing references, tagged or not: an agent you untagged, or pointed at one of these skills by
/// hand, keeps it. A failure is a `cleanup` warning, since the agent is already right, with the
/// fix `fix` gives for that skill's id.
fn clean_up(
    agent: &str,
    keep: &[String],
    fix: impl Fn(&str) -> String,
    listing: &mut Listing,
    ctx: &ProviderContext,
    warnings: &mut Vec<Diagnostic>,
) {
    let used = skill_ids(
        listing
            .agents
            .iter()
            .flat_map(|a| a["skills"].as_array().into_iter().flatten()),
    );
    let old: Vec<(String, String)> = listing
        .skills
        .iter()
        .filter(|s| is_ours(agent, s))
        .filter_map(|s| {
            // `ours` checked every listed id before the write began, and uploads have theirs.
            let id = path_id(&s["id"]).ok()?;
            Some((id.to_string(), s["display_name"].as_str()?.to_string()))
        })
        .filter(|(id, _)| !keep.contains(id) && !used.contains(id))
        .collect();
    for (id, label) in old {
        let path = format!("/v1/skills/{id}");
        match send(ctx, Method::Delete, &path, &[], None, Purpose::Other) {
            Ok(_) => listing
                .skills
                .retain(|s| s["id"].as_str() != Some(id.as_str())),
            Err(error) => warnings.push(
                Diagnostic::warning(
                    format!("{P}/cleanup"),
                    format!(
                        "couldn't delete the old skill {label} ({id}): {}",
                        message_of(&error)
                    ),
                )
                .with_fix(fix(&id))
                .with_agent(agent)
                .with_path(vec!["agents".into(), agent.into(), "skills".into()]),
            ),
        }
    }
}

pub fn write(
    agent: &str,
    document: &Map<String, Value>,
    uploads: &[Upload],
    listing: &mut Listing,
    ctx: &ProviderContext,
    warnings: &mut Vec<Diagnostic>,
) -> Result<()> {
    // The tagged agent, its id and its listed version: an update carries it, or it would
    // overwrite what changed meanwhile.
    let current = match ours(agent, listing)? {
        Some(live) => {
            let version = live["version"]
                .as_u64()
                .filter(|v| *v >= 1)
                .ok_or_else(|| unreadable(200))?;
            Some((live.clone(), version))
        }
        None => None,
    };
    // 1. Reuse the skill the agent references at its latest version; upload any other.
    let mut uploaded = false;
    let mut references = Vec::new();
    let skills = document.get("skills").and_then(Value::as_array);
    for skill in skills.into_iter().flatten() {
        let label = skill["display_name"].as_str().unwrap_or_default();
        let reused = current.as_ref().and_then(|(current, _)| {
            current["skills"].as_array()?.iter().find_map(|r| {
                let listed = listing.skill(r["skill_id"].as_str()?)?;
                (listed["display_name"] == label
                    && r["version"].is_string()
                    && r["version"] == listed["latest_version_id"])
                    .then(|| (listed["id"].clone(), listed["latest_version_id"].clone()))
            })
        });
        let (id, version) = match reused {
            Some(found) => found,
            None => {
                let (hash, files) = files_of(agent, label, uploads)?;
                let (boundary, body) = multipart(label, hash, &files);
                let content_type = format!("multipart/form-data; boundary={boundary}");
                let created = send(
                    ctx,
                    Method::Post,
                    "/v1/skills",
                    &[],
                    Some((&content_type, body)),
                    Purpose::Other,
                )?;
                // A new skill has a new id: one already listed would make cleanup take it for
                // this skill.
                let new = created["id"]
                    .as_str()
                    .is_some_and(|id| is_id(id) && listing.skill(id).is_none());
                if !new || !created["latest_version_id"].is_string() {
                    return Err(unreadable(200));
                }
                uploaded = true;
                let found = (created["id"].clone(), created["latest_version_id"].clone());
                listing.skills.push(created);
                found
            }
        };
        references.push(json!({ "skill_id": id, "type": "custom", "version": version }));
    }
    // The skills the agent references once this write is done stay, whatever the answer lists.
    let keep = skill_ids(&references);
    // 2. The body: the document, each skill as its reference.
    let mut body = document.clone();
    body.insert("skills".into(), Value::Array(references));
    let saved = match &current {
        // 3. No live agent with the tag: create it, tagged.
        None => {
            body.insert("name".into(), json!(agent));
            body.insert("metadata".into(), json!({ "escadre_agent": agent }));
            let body = sorted_json(&Value::Object(body));
            send(
                ctx,
                Method::Post,
                "/v1/agents",
                &[],
                Some(("application/json", body)),
                Purpose::Other,
            )?
        }
        // 4. Otherwise only what differs, with the listed version.
        Some((current, version)) => {
            let projected = project(current, listing);
            let differs: Vec<&str> = document
                .iter()
                .filter(|(key, wanted)| projected.get(key.as_str()) != Some(*wanted))
                .map(|(key, _)| key.as_str())
                .collect();
            if differs.is_empty() && !uploaded {
                // Nothing to send, but a skill an earlier write couldn't delete still goes, unless
                // the listing doesn't say which skills the agent uses: then none does.
                if current["skills"].is_array() {
                    clean_up(agent, &keep, tried_again, listing, ctx, warnings);
                }
                return Ok(());
            }
            // Servers must be referenced by the resulting tools: always both.
            let servers = differs
                .iter()
                .any(|k| matches!(*k, "mcp_servers" | "tools"));
            let sent = |key: &str| {
                differs.contains(&key)
                    || (servers && matches!(key, "mcp_servers" | "tools"))
                    || (uploaded && key == "skills")
            };
            let mut changes: Map<String, Value> =
                body.into_iter().filter(|(key, _)| sent(key)).collect();
            changes.insert("version".into(), json!(version));
            let path = format!("/v1/agents/{}", path_id(&current["id"])?);
            let body = sorted_json(&Value::Object(changes));
            send(
                ctx,
                Method::Post,
                &path,
                &[],
                Some(("application/json", body)),
                Purpose::Update(agent),
            )?
        }
    };
    let saved = saved_agent(agent, saved)?;
    listing.put_agent(saved);
    // 5. The old skills go, unless a live agent references them: the listing holds the saved
    // agent now.
    clean_up(agent, &keep, tried_again, listing, ctx, warnings);
    Ok(())
}

/// Archives the tagged agent, then deletes its skills (M6 spec §5.7 `remove`).
pub fn remove(
    agent: &str,
    listing: &mut Listing,
    ctx: &ProviderContext,
    warnings: &mut Vec<Diagnostic>,
) -> Result<()> {
    if let Some(live) = ours(agent, listing)? {
        let id = path_id(&live["id"])?.to_string();
        let path = format!("/v1/agents/{id}/archive");
        let archived = send(ctx, Method::Post, &path, &[], None, Purpose::Other)?;
        // Only an archived agent no longer uses its skills.
        if !archived["archived_at"].is_string() {
            return Err(unreadable(200));
        }
        listing
            .agents
            .retain(|a| a["id"].as_str() != Some(id.as_str()));
    }
    // Escadre forgets the agent here, so no later apply deletes what's left.
    let yourself = |id: &str| {
        format!("delete {id} in the account yourself; Escadre no longer manages {agent} there")
    };
    clean_up(agent, &[], yourself, listing, ctx, warnings);
    Ok(())
}
