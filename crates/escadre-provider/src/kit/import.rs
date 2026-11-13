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

/// The words that make a name a secret's (§7.4), with `PWD`, `CREDS`, `PASSPHRASE` and the
/// compounds tools write as one word.
const SECRET_WORDS: &[&str] = &[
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
    "PWD",
    "CREDS",
    "APITOKEN",
    "AUTHTOKEN",
    "ACCESSTOKEN",
    "SECRETKEY",
    "PASSPHRASE",
    "CLIENTSECRET",
    "PRIVATEKEY",
    "REFRESHTOKEN",
];

/// True when one of `name`'s words, uppercased and without trailing digits, is a secret word:
/// §7.4's, `PWD`, `CREDS`, or a compound such as `AUTHTOKEN`. Words split on `_`, `-` and `.`,
/// and where camelCase starts a word: an uppercase letter after a lowercase letter or a digit
/// (`accessToken`, `oauth2Token`), or before a lowercase one (`APIToken`, `XToken`), except
/// inside `OAuth`. `AUTH0` names a vendor, not a secret.
/// `GITHUB_PERSONAL_ACCESS_TOKEN`, `api-key`, `auth.token`, `MYSQL_PWD`, `TOKEN2`; not `PATH`,
/// `LOG_LEVEL`, `tokenizer`, `APIHost`, `OAuthClientId` or `AUTH0_DOMAIN`.
pub fn is_secret_name(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let mut words = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let starts_word = c.is_uppercase()
            && match chars[..i] {
                [] => false,
                [.., before] if before.is_lowercase() || before.is_ascii_digit() => true,
                [.., before] => {
                    chars.get(i + 1).is_some_and(|next| next.is_lowercase())
                        && !(before == 'O' && chars[i..].starts_with(&['A', 'u', 't', 'h']))
                }
            };
        if starts_word {
            words.push('_');
        }
        words.push(c);
    }
    words.to_uppercase().split(['_', '-', '.']).any(|word| {
        word != "AUTH0"
            && SECRET_WORDS.contains(&word.trim_end_matches(|c: char| c.is_ascii_digit()))
    })
}

/// True when `url` holds a literal credential (§7.4): userinfo (`https://user:pw@host`) whose
/// user or password isn't only `${NAME}` references, or a query parameter whose name passes
/// [`is_secret_name`] (`?api_key=…`) and whose value isn't one `${NAME}`.
pub fn url_has_credential(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if let Some((userinfo, _)) = authority.rsplit_once('@')
        && !userinfo
            .split(':')
            .all(|part| part.is_empty() || only_references(part))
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

/// What in `args` passes a literal secret, named without its value, so callers can print it:
/// - a flag whose name passes [`is_secret_name`], with its value in the same arg (`--token=…`,
///   `--token:…`, `--api-key …`) or in the next one: the flag, `--api-key`, `--redis.password`;
/// - an assignment whose name passes it, as an arg, a flag's value in the same arg or a `-D`
///   property, each one of a comma list (`GITHUB_TOKEN=…`, `-e GITHUB_TOKEN=…`,
///   `--env=GITHUB_TOKEN=…`, `-Dpassword=…`, `--set image.tag=1,auth.token=…`): the name;
/// - a header after `-H` or a flag whose name holds `header`, or glued to `-H`, whose name
///   passes it or is `Cookie`, written `Name: value` or as two args (`--headers Authorization
///   "Bearer …"`): the header, `Authorization`;
/// - an arg, or a flag's value in the same arg, that [`url_has_credential`] flags: `url`;
/// - an arg, a flag's value in the same arg, an assigned value or a header value that starts
///   with a known token prefix (`ghp_`, `sk-`, `xoxb-`, …): `an argument`.
///
/// A value is literal unless it's blank or only `${NAME}` references after an optional
/// `Bearer `. The next arg is a flag's value unless it starts with `--`; `--no-…` flags take
/// none. A flag whose name ends in `file`, `path`, `stdin`, `mode`, `url`, `uri`, `type`,
/// `method`, `endpoint`, `dir`, `limit`, `count`, `ttl`, `timeout`, `size` or `length` names
/// something else, not a secret. A flag that may be the previous flag's value (it starts with
/// one `-`) is named `an argument` too, since its text may be that value.
pub fn secret_flag(args: &[String]) -> Option<&str> {
    (0..args.len()).find_map(|i| secret_at(args, i))
}

/// The label for a secret whose arg can't be named without risking its value.
const AN_ARGUMENT: &str = "an argument";

/// [`secret_flag`] for `args[i]`, whose value may sit in the args after it.
fn secret_at(args: &[String], i: usize) -> Option<&str> {
    let arg = args[i].as_str();
    let after = |n: usize| {
        args.get(i + n)
            .map(String::as_str)
            .filter(|next| !next.starts_with("--"))
    };
    // A header glued to `-H` (`-HAuthorization: …`) or a property glued to `-D`
    // (`-Dpassword=…`). Without a secret there, `arg` is still read as a flag below.
    let glued = arg
        .strip_prefix("-H")
        .filter(|rest| rest.starts_with(is_key_char))
        .and_then(secret_header)
        .or_else(|| {
            arg.strip_prefix("-D")
                .filter(|rest| rest.contains('='))
                .and_then(secret_value)
        });
    if glued.is_some() {
        return glued;
    }
    let Some((flag, name, inline)) = split_flag(arg) else {
        return secret_value(arg);
    };
    let may_be_a_value = i > 0
        && !arg.starts_with("--")
        && split_flag(&args[i - 1]).is_some_and(|(_, _, inline)| inline.is_none());
    let flag = if may_be_a_value { AN_ARGUMENT } else { flag };
    let value = inline.or_else(|| after(1).filter(|_| !name.starts_with("no-")));
    let after_value = if inline.is_some() { after(1) } else { after(2) };
    if is_header_flag(name)
        && let Some(header) = value.and_then(|value| secret_header_arg(value, after_value))
    {
        return Some(header);
    }
    if is_secret_flag(name) {
        return value.is_some_and(is_literal).then_some(flag);
    }
    inline.and_then(secret_value)
}

/// `-H`, or a flag whose name holds `header` (`--header`, `--headers`, `--http-header`).
fn is_header_flag(name: &str) -> bool {
    name == "H" || name.to_ascii_lowercase().contains("header")
}

/// The secret header a header flag's `value` passes: `Name: value` in one arg, or a header name
/// whose value is the arg after it, `next` (`--headers Authorization "Bearer …"`).
fn secret_header_arg<'a>(value: &'a str, next: Option<&'a str>) -> Option<&'a str> {
    if value.contains(':') {
        return secret_header(value);
    }
    (is_secret_header_name(value) && next.is_some_and(is_literal)).then_some(value)
}

/// Endings of flag names that name a path, a mode, a place or a number rather than a secret
/// (`--token-file`, `--password-stdin`, `--auth-mode`, `--token-url`, `--token-limit`).
const NOT_SECRET_ENDINGS: [&str; 16] = [
    "file", "path", "stdin", "mode", "url", "uri", "type", "method", "endpoint", "dir", "limit",
    "count", "ttl", "timeout", "size", "length",
];

fn is_secret_flag(name: &str) -> bool {
    is_secret_name(name) && !NOT_SECRET_ENDINGS.iter().any(|end| name.ends_with(end))
}

/// `arg` as a flag: the dashes and the name (`--api-key`, `--redis.password`), the name alone,
/// and what follows the character after the name in the same arg (`=`, `:`, a blank), if
/// anything does. `None` when `arg` doesn't start with `-` and a name.
fn split_flag(arg: &str) -> Option<(&str, &str, Option<&str>)> {
    let start = arg.len() - arg.trim_start_matches('-').len();
    let end = arg[start..]
        .find(|c: char| !is_key_char(c))
        .map_or(arg.len(), |len| start + len);
    if start == 0 || end == start {
        return None;
    }
    let mut rest = arg[end..].chars();
    let inline = rest.next().map(|_| rest.as_str());
    Some((&arg[..end], &arg[start..end], inline))
}

/// A character of a flag, assignment or header name: `[A-Za-z0-9_.-]`.
fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// `name` is a key: `[A-Za-z0-9_.-]+` (`auth.token`, `X-Api-Key`).
fn is_key(name: &str) -> bool {
    !name.is_empty() && name.chars().all(is_key_char)
}

/// `name` is a key that passes [`is_secret_name`].
fn is_secret_key(name: &str) -> bool {
    is_key(name) && is_secret_name(name)
}

/// A header whose literal value is a credential: its name passes [`is_secret_name`], or it's
/// `Cookie`.
fn is_secret_header_name(name: &str) -> bool {
    is_secret_key(name) || name.eq_ignore_ascii_case("cookie")
}

/// The name of the secret `value` holds: an assignment's name when it passes [`is_secret_name`]
/// and its value is literal (`NAME=…`, and each `NAME=…` after a comma), `url` when
/// [`url_has_credential`] flags it, and [`AN_ARGUMENT`] when it or an assigned value starts with
/// a known token prefix.
fn secret_value(value: &str) -> Option<&str> {
    // A rest made of `=` only is base64 padding (`aBcKeyXyZ==`), not an assignment.
    let assignments = || {
        std::iter::once(value)
            .chain(value.split(',').skip(1))
            .filter_map(|part| part.split_once('='))
            .filter(|(_, rest)| !rest.chars().all(|c| c == '='))
    };
    if let Some((name, _)) =
        assignments().find(|(name, rest)| is_secret_key(name) && is_literal(rest))
    {
        return Some(name);
    }
    if value.contains("://") && url_has_credential(value) {
        return Some("url");
    }
    (has_token_prefix(value) || assignments().any(|(_, rest)| has_token_prefix(rest)))
        .then_some(AN_ARGUMENT)
}

/// The name of header `Name: value` when it's [`is_secret_header_name`] and the value is
/// literal, or when the value starts with a known token prefix ([`AN_ARGUMENT`] if the name
/// isn't a key).
fn secret_header(header: &str) -> Option<&str> {
    let (name, value) = header.split_once(':')?;
    let name = name.trim();
    if is_secret_header_name(name) && is_literal(value) {
        return Some(name);
    }
    has_token_prefix(value).then_some(if is_key(name) { name } else { AN_ARGUMENT })
}

/// Prefixes well-known services give their tokens.
const TOKEN_PREFIXES: [&str; 19] = [
    "sk-",
    "sk_live_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xapp-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "hf_",
    "npm_",
    "pypi-",
    "dop_v1_",
];

/// `text`, trimmed and after an optional `Bearer `, starts with one of [`TOKEN_PREFIXES`] and
/// goes on after it.
fn has_token_prefix(text: &str) -> bool {
    let text = text.trim();
    let text = text.strip_prefix("Bearer ").unwrap_or(text);
    TOKEN_PREFIXES
        .iter()
        .any(|prefix| text.len() > prefix.len() && text.starts_with(prefix))
}

/// `value` holds text a secret could hide in: it isn't blank, and isn't only `${NAME}`
/// references after an optional `Bearer ` (`${T}`, `${A}${B}`, `Bearer ${T}`).
fn is_literal(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && !only_references(value.strip_prefix("Bearer ").unwrap_or(value))
}

/// `text` is one or more `${NAME}` references, with nothing else but blanks.
fn only_references(text: &str) -> bool {
    let mut rest = text;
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
/// channel token. Each is a variable name: an empty one is left out, and one that starts with a
/// digit gets a `_` in front.
pub fn variable_candidates(agent: &str, slot: &SecretSlot) -> Vec<String> {
    let a = var_part(agent);
    let names = match slot {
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
            let (c, s) = (var_part(channel), var_part(suffix));
            vec![format!("{c}_{s}"), format!("{a}_{c}_{s}")]
        }
    };
    names
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(|name| {
            if name.starts_with(|c: char| c.is_ascii_digit()) {
                format!("_{name}")
            } else {
                name
            }
        })
        .collect()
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
