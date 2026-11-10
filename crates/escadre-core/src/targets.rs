//! SSH targets: named lists of hosts (M2 spec §1).

use crate::grammar::{is_host_name, is_user};

/// One host of a target, with the target's defaults applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    /// `[user@]host[:port]`, with only the parts that are set. Unique within a target.
    pub key: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// Absolute path of a private key on this machine.
    pub identity: Option<String>,
}

impl Host {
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
        }
    }
}

/// A target whose checks passed, its hosts in `hosts` order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTarget {
    pub name: String,
    pub hosts: Vec<Host>,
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
