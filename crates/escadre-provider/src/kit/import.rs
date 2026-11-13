//! Rules every provider's `list` shares (M7 spec §4, §7.2, §7.4): native names as agent names,
//! which values count as secrets, the variable names import proposes, and the instruction rule.
//!
//! Nothing here returns or prints a value it judges: messages name keys, flags and places only.

use crate::Diagnostic;

/// The first line of every instruction file Escadre writes (M1 §6).
pub const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->";

/// The name rule (§7.2): lowercase, each run of characters outside `[a-z0-9]` becomes `-`, `-`
/// trimmed, `agent-` in front when it doesn't start with a letter, cut to 63 characters and a
/// trailing `-` trimmed.
pub fn agent_name(native: &str) -> String {
    let mut name = String::new();
    for c in native.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_matches('-');
    let name = if name.starts_with(|c: char| c.is_ascii_lowercase()) {
        name.to_string()
    } else {
        format!("agent-{name}")
    };
    let cut: String = name.chars().take(63).collect();
    cut.trim_end_matches('-').to_string()
}

/// The words that make a tool `env` name a secret's (§7.4).
const SECRET_WORDS: [&str; 12] = [
    "TOKEN",
    "KEY",
    "APIKEY",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PASS",
    "PAT",
    "AUTH",
    "AUTHORIZATION",
    "CREDENTIAL",
    "CREDENTIALS",
];

/// True when `name`, split on `_`, `-` and where a lowercase letter or a digit meets an uppercase
/// letter, then uppercased, holds one of §7.4's words: `GITHUB_PERSONAL_ACCESS_TOKEN`, `api-key`,
/// `DB_PASS`, `accessToken`, `oauth2Token`; not `PATH`, `LOG_LEVEL` or `tokenizer`.
pub fn is_secret_name(name: &str) -> bool {
    let mut words = String::new();
    let mut lower_or_digit = false;
    for c in name.chars() {
        if lower_or_digit && c.is_uppercase() {
            words.push('_');
        }
        lower_or_digit = c.is_lowercase() || c.is_ascii_digit();
        words.push(c);
    }
    words
        .to_uppercase()
        .split(['_', '-'])
        .any(|word| SECRET_WORDS.contains(&word))
}

/// True when `url` holds a literal credential (§7.4): userinfo (`https://user:pw@host`), or a
/// query parameter whose name passes [`is_secret_name`] (`?api_key=…`). A value written as
/// `${NAME}` isn't literal.
pub fn url_has_credential(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if let Some((userinfo, _)) = authority.rsplit_once('@')
        && !is_variable(userinfo)
    {
        return true;
    }
    query(rest).split('&').any(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        is_secret_name(name) && !value.is_empty() && !is_variable(value)
    })
}

/// The query string of `url`: after its first `?`, up to a `#`.
fn query(url: &str) -> &str {
    url.split_once('?')
        .map_or("", |(_, query)| query.split('#').next().unwrap_or_default())
}

/// `value` is exactly one `${NAME}`.
pub fn is_variable(value: &str) -> bool {
    value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
}

/// `import/literal-value` (§12): import keeps the value at `path` in `escadre.yaml`
/// (`tools.github.env.LOG_LEVEL`) as text. Names the place, never the value.
pub fn literal_value(path: &str) -> Diagnostic {
    Diagnostic::warning(
        "import/literal-value",
        format!("{path} stays as text in escadre.yaml"),
    )
    .with_fix("make it a variable if it's a secret")
}

/// [`literal_value`] for the url of tool `tool` when its query string holds text that isn't a
/// `${NAME}`: a secret the name rule misses there would go into `escadre.yaml`. Callers refuse a
/// url [`url_has_credential`] flags first.
pub fn literal_url(tool: &str, url: &str) -> Option<Diagnostic> {
    query(url)
        .split('&')
        .any(|pair| {
            let text = pair.split_once('=').map_or(pair, |(_, value)| value);
            !text.is_empty() && !is_variable(text)
        })
        .then(|| literal_value(&format!("tools.{tool}.url")))
}

/// The flag in `args` that passes a secret, as written up to any `=`: `--token` for
/// `--token=…`, or `--api-key` when the arg after it is its value, if the flag's name passes
/// [`is_secret_name`] and the value holds literal text (it isn't empty, and isn't only `${NAME}`
/// references after an optional `Bearer `). An arg after a flag is its value unless it starts
/// with `-`. `--no-…` flags take no value, and a name ending in `-file`, `-path`, `_file` or
/// `_path` names a path, not a secret. Never the value, so callers can print it.
pub fn secret_flag(args: &[String]) -> Option<&str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg.as_str(), None),
        };
        let name = flag.strip_prefix('-')?.trim_start_matches('-');
        if name.is_empty()
            || name.starts_with("no-")
            || PATH_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
            || !is_secret_name(name)
        {
            return None;
        }
        let value = match inline {
            Some(value) => value,
            None => args
                .get(i + 1)
                .map(String::as_str)
                .filter(|next| !next.starts_with('-'))?,
        };
        (!value.is_empty() && !only_variables(value)).then_some(flag)
    })
}

/// Flag name endings that name a path (`--token-file`), not a secret.
const PATH_SUFFIXES: [&str; 4] = ["-file", "-path", "_file", "_path"];

/// `value` is one or more `${NAME}` references and nothing else but blanks and a leading
/// `Bearer `: `${T}`, `${A}${B}`, `Bearer ${T}`. Nothing literal to leak.
fn only_variables(value: &str) -> bool {
    let mut rest = value.strip_prefix("Bearer ").unwrap_or(value);
    let mut any = false;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return any;
        }
        let Some(end) = rest.find('}') else {
            return false;
        };
        if !is_variable(&rest[..=end]) {
            return false;
        }
        any = true;
        rest = &rest[end + 1..];
    }
}

/// A name as a part of a variable name (§7.4): uppercased, every character outside `[A-Z0-9]`
/// turned into `_`.
pub fn var_part(name: &str) -> String {
    name.to_uppercase()
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() || c.is_ascii_digit() {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Where a secret sits, which decides the variable names import tries for it (§7.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretSlot {
    /// `tools.<tool>.env.<key>`.
    Env { tool: String, key: String },
    /// `tools.<tool>.headers.<header>`, its whole value.
    Header { tool: String, header: String },
    /// `tools.<tool>.headers.Authorization` as `Bearer <value>`: the token after `Bearer `.
    Bearer { tool: String },
    /// A channel token: `suffix` is `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN` or `TELEGRAM_BOT_TOKEN`.
    Channel { channel: String, suffix: String },
}

/// The variable names import tries for a secret of agent `agent`, in order (§7.4):
/// `K`, `<T>_K`, `<A>_<T>_K` for an `env` key; `<T>_<H>`, `<A>_<T>_<H>` for a header;
/// `<T>_TOKEN`, `<A>_<T>_TOKEN` for a bearer token; `<C>_<suffix>`, `<A>_<C>_<suffix>` for a
/// channel token.
pub fn variable_candidates(agent: &str, slot: &SecretSlot) -> Vec<String> {
    let a = var_part(agent);
    match slot {
        SecretSlot::Env { tool, key } => {
            let (t, k) = (var_part(tool), var_part(key));
            vec![k.clone(), format!("{t}_{k}"), format!("{a}_{t}_{k}")]
        }
        SecretSlot::Header { tool, header } => {
            let (t, h) = (var_part(tool), var_part(header));
            vec![format!("{t}_{h}"), format!("{a}_{t}_{h}")]
        }
        SecretSlot::Bearer { tool } => {
            let t = var_part(tool);
            vec![format!("{t}_TOKEN"), format!("{a}_{t}_TOKEN")]
        }
        SecretSlot::Channel { channel, suffix } => {
            let c = var_part(channel);
            vec![format!("{c}_{suffix}"), format!("{a}_{c}_{suffix}")]
        }
    }
}

/// The body of an instruction file (§4's instruction rule): `text` without Escadre's header line
/// and one empty line after it, when its first line is that header.
pub fn instruction_body(text: &str) -> &str {
    let Some(rest) = text.strip_prefix(HEADER) else {
        return text;
    };
    let Some(rest) = rest.strip_prefix('\n') else {
        // The header is only the first line when a newline ends it (or nothing follows).
        return if rest.is_empty() { rest } else { text };
    };
    rest.strip_prefix('\n').unwrap_or(rest)
}

/// The instruction rule's normal form: the header, an empty line, the body without trailing
/// `\n`s, then one `\n`; M1's rendering of a role that is the body.
pub fn instruction_normal_form(text: &str) -> String {
    format!(
        "{HEADER}\n\n{}\n",
        instruction_body(text).trim_end_matches('\n')
    )
}

/// The role file import writes for role text `role` (§7.2): the text ending with one `\n`, after
/// an empty front matter (`---\n---\n`) when it starts with `---`, since M1 strips front matter
/// from role files.
pub fn role_file(role: &str) -> String {
    let guard = if role.starts_with("---") {
        "---\n---\n"
    } else {
        ""
    };
    format!("{guard}{}\n", role.trim_end_matches('\n'))
}
