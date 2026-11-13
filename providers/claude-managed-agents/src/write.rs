//! `write` and `remove` (M6 spec §5.7): skills first, then one create or one versioned update
//! with only the members that differ, then the old skills go.

use escadre_provider::http::Method;
use escadre_provider::{Diagnostic, Error, ProviderContext, Result, SkillFile, SkillSpec, Upload};
use serde_json::{Map, Value, json};

use crate::P;
use crate::account::{Listing, Purpose, is_id, message_of, send, sorted_json, unreadable};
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

/// The ids of the custom skills `agent` references.
fn referenced(agent: &Value) -> Vec<String> {
    agent["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["skill_id"].as_str().map(str::to_string))
        .collect()
}

/// Deletes every listed skill of `agent` (`escadre:<agent>/...`) that `keep` doesn't hold; a
/// failure is a `cleanup` warning, since the agent is already right.
fn clean_up(
    agent: &str,
    keep: &[String],
    listing: &mut Listing,
    ctx: &ProviderContext,
    warnings: &mut Vec<Diagnostic>,
) {
    let prefix = format!("escadre:{agent}/");
    let old: Vec<(String, String)> = listing
        .skills
        .iter()
        .filter_map(|s| {
            Some((
                s["id"].as_str()?.to_string(),
                s["display_name"].as_str()?.to_string(),
            ))
        })
        .filter(|(id, label)| label.starts_with(&prefix) && !keep.contains(id))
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
                .with_fix("delete it in the account; the next apply tries again")
                .with_agent(agent)
                .with_path(vec!["agents".into(), agent.into(), "skills".into()]),
            ),
        }
    }
}

pub fn write(
    agent: &str,
    document: &Value,
    uploads: &[Upload],
    listing: &mut Listing,
    ctx: &ProviderContext,
    warnings: &mut Vec<Diagnostic>,
) -> Result<()> {
    // The tagged agent and its listed version: an update carries it, or it would overwrite what
    // changed meanwhile.
    let current = match listing.agent(agent)? {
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
    for skill in document["skills"].as_array().into_iter().flatten() {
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
                if !is_id(&created["id"]) || !created["latest_version_id"].is_string() {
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
    // 2. The body: the document, each skill as its reference.
    let mut body: Map<String, Value> = document.as_object().cloned().unwrap_or_default();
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
            let mut changes: Map<String, Value> = Map::new();
            for (key, wanted) in document.as_object().into_iter().flatten() {
                if projected.get(key) != Some(wanted) {
                    changes.insert(key.clone(), body[key].clone());
                }
            }
            if changes.is_empty() && !uploaded {
                return Ok(());
            }
            // Servers must be referenced by the resulting tools: always both.
            if changes.contains_key("mcp_servers") || changes.contains_key("tools") {
                changes.insert("mcp_servers".into(), body["mcp_servers"].clone());
                changes.insert("tools".into(), body["tools"].clone());
            }
            if uploaded {
                changes.insert("skills".into(), body["skills"].clone());
            }
            changes.insert("version".into(), json!(version));
            // The listing holds only ids `is_id` takes.
            let path = format!("/v1/agents/{}", current["id"].as_str().unwrap_or_default());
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
    if !is_id(&saved["id"]) {
        return Err(unreadable(200));
    }
    let keep = referenced(&saved);
    listing.put_agent(saved);
    // 5. The skills the agent no longer references go.
    clean_up(agent, &keep, listing, ctx, warnings);
    Ok(())
}

/// Archives the tagged agent, then deletes its skills (M6 spec §5.7 `remove`).
pub fn remove(
    agent: &str,
    listing: &mut Listing,
    ctx: &ProviderContext,
    warnings: &mut Vec<Diagnostic>,
) -> Result<()> {
    if let Some(live) = listing.agent(agent)? {
        // The listing holds only ids `is_id` takes.
        let id = live["id"].as_str().unwrap_or_default().to_string();
        let path = format!("/v1/agents/{id}/archive");
        send(ctx, Method::Post, &path, &[], None, Purpose::Other)?;
        listing
            .agents
            .retain(|a| a["id"].as_str() != Some(id.as_str()));
    }
    clean_up(agent, &[], listing, ctx, warnings);
    Ok(())
}
