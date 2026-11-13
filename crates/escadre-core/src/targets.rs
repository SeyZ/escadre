//! SSH targets: named lists of hosts (M2 spec §1).

use crate::grammar::{is_host_name, is_user};

/// One host of a target, with the target's defaults applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    /// The `hosts` entry as written, `[user@]host[:port]`, unique within a target. The target's
    /// defaults never go into it, so adding a default `user` or `port` keeps every id in state.
    pub key: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// Absolute path of a private key on this machine.
    pub identity: Option<String>,
    /// Known only from state: no target in the config lists this host any more.
    pub unlisted: bool,
}

impl Host {
    /// `host` reached as `user` on `port`; the key holds exactly these parts.
    pub fn new(host: &str, user: Option<&str>, port: Option<u16>, identity: Option<&str>) -> Host {
        let mut key = String::new();
        if let Some(user) = user {
            key.push_str(user);
            key.push('@');
        }
        key.push_str(host);
        if let Some(port) = port {
            key.push_str(&format!(":{port}"));
        }
        Host {
            key,
            host: host.to_string(),
            user: user.map(str::to_string),
            port,
            identity: identity.map(str::to_string),
            unlisted: false,
        }
    }

    /// This host reached with a target's defaults for the parts its entry leaves out. The key
    /// stays the entry as written.
    pub fn with_defaults(
        self,
        user: Option<&str>,
        port: Option<u16>,
        identity: Option<&str>,
    ) -> Host {
        Host {
            user: self.user.or_else(|| user.map(str::to_string)),
            port: self.port.or(port),
            identity: identity.map(str::to_string),
            ..self
        }
    }
}

/// A target whose checks passed: machines, its hosts in `hosts` order, or a provider account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTarget {
    pub name: String,
    /// Empty for a provider account.
    pub hosts: Vec<Host>,
    /// M6: the variable holding the account's key, for a target with an `api_key`.
    pub api_key: Option<String>,
}

/// Why a host string was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadHost {
    /// Not `[user@]host[:port]`.
    Malformed,
    /// The port is digits, but not between 1 and 65535.
    Port,
}

/// `[user@]host[:port]` (M2 spec §1). The key holds the parts as written; there's no identity.
pub fn parse_host(s: &str) -> Result<Host, BadHost> {
    let (user, rest) = match s.split_once('@') {
        Some((user, rest)) => (Some(user), rest),
        None => (None, s),
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    if user.is_some_and(|u| !is_user(u)) || !is_host_name(host) {
        return Err(BadHost::Malformed);
    }
    let port = match port {
        None => None,
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            match digits.parse::<u16>() {
                Ok(port) if port >= 1 => Some(port),
                _ => return Err(BadHost::Port),
            }
        }
        Some(_) => return Err(BadHost::Malformed),
    };
    Ok(Host::new(host, user, port, None))
}
