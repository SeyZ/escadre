//! Custom skills (M6 spec §5.4): their labels, the files Escadre uploads, and the multipart body.

use escadre_provider::{SkillSpec, Upload};
use sha2::{Digest, Sha256};

/// The first 16 hex characters of the sha256 of `[[path, content], ...]`, files in path order.
pub fn hash(skill: &SkillSpec) -> String {
    let files: Vec<[&str; 2]> = skill
        .files
        .iter()
        .map(|f| [f.path.as_str(), f.content.as_str()])
        .collect();
    // A list of string pairs always serializes.
    let json = serde_json::to_string(&files).unwrap_or_default();
    let digest = Sha256::digest(json.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// `escadre:<agent>/<skill>@sha256-<h>`: the skill's label in the account.
pub fn display_name(agent: &str, skill: &SkillSpec) -> String {
    format!("escadre:{agent}/{}@sha256-{}", skill.name, hash(skill))
}

/// Every file of `skills` as `<skill>/<path>`, skills in agent order, files in path order.
pub fn uploads(skills: &[SkillSpec]) -> Vec<Upload> {
    skills
        .iter()
        .flat_map(|skill| {
            skill.files.iter().map(|f| Upload {
                path: format!("{}/{}", skill.name, f.path),
                content: f.content.clone(),
            })
        })
        .collect()
}

/// Whether `path` can go up as the name of a skill file: posix segments that are neither empty,
/// `.` nor `..`, and no character that could end the quoted `filename` parameter or start a header
/// line there (M6 spec §5.7): `"`, `\`, a control character (C0, DEL, C1), U+2028 or U+2029.
pub(crate) fn uploadable(path: &str) -> bool {
    let unsafe_char = |c: char| matches!(c, '"' | '\\' | '\u{2028}' | '\u{2029}') || c.is_control();
    !path.contains(unsafe_char) && path.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

/// The boundary and body of a skill upload (M6 spec §5.7): `escadre-<h>`, extended with `-1`,
/// `-2`... until no file holds it; a `display_name` part, then one `files[]` part per file.
///
/// File names are written as they are into a quoted `filename` parameter: pass only the uploads
/// of a resource `render` gave, since `render` refuses every name that could break that header
/// (`skill-path`). Debug builds assert it.
pub fn multipart(display_name: &str, hash: &str, files: &[Upload]) -> (String, Vec<u8>) {
    debug_assert!(
        files.iter().all(|f| uploadable(&f.path)),
        "multipart takes only the uploads render gives"
    );
    let base = format!("escadre-{hash}");
    let mut boundary = base.clone();
    let mut n = 0;
    while files.iter().any(|f| f.content.contains(&boundary)) || display_name.contains(&boundary) {
        n += 1;
        boundary = format!("{base}-{n}");
    }
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"display_name\"\r\n\r\n{display_name}\r\n"
    );
    for file in files {
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n{}\r\n",
            file.path, file.content
        ));
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    (boundary, body.into_bytes())
}

/// The `name` and `description` of `SKILL.md`'s front matter, `None` without one: no `---` line
/// closes it, or `name` or `description` is there twice, which parsers read differently. Values
/// are trimmed, and one pair of matching quotes around them dropped.
pub fn front_matter(skill_md: &str) -> Option<(Option<String>, Option<String>)> {
    let rest = skill_md
        .strip_prefix("---\n")
        .or_else(|| skill_md.strip_prefix("---\r\n"))?;
    let mut name = None;
    let mut description = None;
    for line in rest.lines() {
        let line = line.trim_end_matches('\r');
        if line == "---" {
            return Some((name, description));
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        // As YAML reads it: an indented key belongs to a nested mapping, and a key may be
        // quoted, or spaced before its colon.
        if key.starts_with([' ', '\t']) {
            continue;
        }
        let slot = match unquoted(key) {
            "name" => &mut name,
            "description" => &mut description,
            _ => continue,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(unquoted(value).to_string());
    }
    None
}

/// `text` trimmed, without one pair of matching quotes around it.
fn unquoted(text: &str) -> &str {
    let text = text.trim();
    ['"', '\'']
        .iter()
        .find_map(|q| text.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(text)
}
