//! Running a provider's `detect` on one placement (M7 spec §3.1, §3.4): read-only, with a fresh
//! probe, and with every warning naming the host it came from.

use escadre_provider::kit::detect::failed;
use escadre_provider::{
    DetectContext, Detection, Diagnostic, Error, Probe, Provider, ReadOnlyFs, Result, VersionOutput,
};

use crate::api::ApiService;
use crate::hosts::Hosts;

/// `provider.detect` on `host` (a host key; `None` is this machine). Its file system refuses
/// writes, its probe is new, and on a host its warnings carry the host key and `<p>/not-on-path`
/// reads as SSH sessions see `PATH`.
pub fn detect_on(provider: &dyn Provider, hosts: &dyn Hosts, host: Option<&str>) -> Detection {
    let ctx = match hosts.context(host, &provider.env(), &provider.env_presence()) {
        Ok(ctx) => ctx,
        Err(error) => return on_host(failed(error), host),
    };
    let probe = match hosts.probe(host) {
        Ok(probe) => probe,
        Err(error) => return on_host(failed(error), host),
    };
    let fs = ReadOnlyFs::new(ctx.fs, provider.name(), "detecting");
    let detection = provider.detect(&DetectContext::new(ctx.with_fs(&fs), &*probe));
    on_host(detection, host)
}

/// `provider.detect` on its account whose key is in `key_var`, without the account's transport,
/// so nothing is sent. When the account's base URL isn't `service`'s, the core says so: it owns
/// base URLs and the variable that changes them (DECISIONS 73, R8).
pub fn detect_account(
    provider: &dyn Provider,
    service: &ApiService,
    hosts: &dyn Hosts,
    key_var: &str,
) -> Detection {
    let ctx = match hosts.account(provider.name(), key_var) {
        Ok(ctx) => ctx,
        Err(error) => return failed(error),
    };
    let fs = ReadOnlyFs::new(ctx.fs, provider.name(), "detecting");
    let mut detection = provider.detect(&DetectContext::new(ctx.with_fs(&fs), &NoProbe));
    if let Some(account) = &ctx.account
        && account.base_url != service.base_url
    {
        detection.diagnostics.push(
            Diagnostic::warning(
                format!("{}/base-url", service.provider),
                format!(
                    "{} is set, so Escadre talks to {}",
                    service.base_url_env, account.base_url
                ),
            )
            .with_fix(format!("unset it to use {}", service.base_url)),
        );
    }
    detection
}

/// An account runs nothing.
struct NoProbe;

impl Probe for NoProbe {
    fn which(&self, _name: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn version(&self, path: &str) -> Result<VersionOutput> {
        Err(Error::Message(format!(
            "{path} isn't a path which returned"
        )))
    }
}

fn on_host(mut detection: Detection, host: Option<&str>) -> Detection {
    let Some(key) = host else {
        return detection;
    };
    for d in &mut detection.diagnostics {
        d.host.get_or_insert_with(|| key.to_string());
        if d.code.ends_with("/not-on-path") {
            d.message = d
                .message
                .replace("isn't on PATH", "isn't on the PATH of SSH sessions");
            d.fix =
                Some("add it to PATH in a file non-interactive shells read, like ~/.bashrc".into());
        }
    }
    detection
}
