//! The checks every provider passes (M3 spec §2). Call [`conformance`] from a `#[test]`.

use std::collections::{BTreeMap, HashSet};

use super::MemoryFs;
use crate::{AgentSpec, HostInfo, Provider, ProviderContext};

/// One agent to run the suite on, rendered for `host`.
#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub agent: AgentSpec,
    /// Defaults to home `/home/test` and an empty environment.
    pub host: Option<HostInfo>,
}

impl Case {
    pub fn new(name: impl Into<String>, agent: AgentSpec) -> Case {
        Case {
            name: name.into(),
            agent,
            host: None,
        }
    }

    /// Renders and runs the case on `host`.
    pub fn on(mut self, host: HostInfo) -> Case {
        self.host = Some(host);
        self
    }
}

/// Runs every rule on every case, each on a fresh [`MemoryFs`]. Panics with
/// `<provider> conformance, <case>: rule <n>, <what failed>` at the first failure.
pub fn conformance(provider: &dyn Provider, cases: &[Case]) {
    if let Err(message) = check_all(provider, cases) {
        panic!("{message}");
    }
}

pub(crate) fn check_all(provider: &dyn Provider, cases: &[Case]) -> Result<(), String> {
    for case in cases {
        check_case(provider, case)
            .map_err(|what| format!("{} conformance, {}: {what}", provider.name(), case.name))?;
    }
    Ok(())
}

fn check_case(provider: &dyn Provider, case: &Case) -> Result<(), String> {
    let host = case.host.clone().unwrap_or_else(|| HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    });
    let fs = MemoryFs::new();
    let ctx = ProviderContext {
        fs: &fs,
        home: host.home.clone(),
        env: host.env.clone(),
    };
    let agent = &case.agent;

    // 1. `render` is pure.
    let render = || {
        provider
            .render(agent, &host)
            .map_err(|e| format!("rule 1, render failed: {e}"))
    };
    let resources = render()?;
    if render()? != resources || !fs.ops().is_empty() {
        return Err("rule 1, render must be pure".into());
    }

    // 2. Unique ids, non-empty labels, and the provider owns every id.
    let mut ids = HashSet::new();
    for resource in &resources {
        if !ids.insert(resource.id.as_str()) {
            return Err(format!("rule 2, {} is rendered twice", resource.id));
        }
        if resource.label.is_empty() {
            return Err(format!("rule 2, {} has no label", resource.id));
        }
        if !provider.owns(&resource.id) {
            return Err(format!(
                "rule 2, {} is not owned by {}",
                resource.id,
                provider.name()
            ));
        }
    }

    // 3 and 4. Every write reads back exactly, and a second identical write changes nothing.
    for (rule, what) in [
        (3, "doesn't read back what was written"),
        (4, "changed after a second identical write"),
    ] {
        for resource in &resources {
            provider
                .write(resource, &ctx)
                .map_err(|e| format!("rule {rule}, writing {} failed: {e}", resource.id))?;
        }
        for resource in &resources {
            let read = provider
                .read(&resource.id, &ctx)
                .map_err(|e| format!("rule {rule}, reading {} failed: {e}", resource.id))?;
            if read.as_deref() != Some(resource.content.as_str()) {
                return Err(format!("rule {rule}, {} {what}", resource.id));
            }
        }
    }

    // 5. Removing twice never fails, and leaves nothing to read.
    for resource in &resources {
        for _ in 0..2 {
            provider
                .remove(&resource.id, &ctx)
                .map_err(|e| format!("rule 5, removing {} failed: {e}", resource.id))?;
        }
    }
    for resource in &resources {
        let read = provider
            .read(&resource.id, &ctx)
            .map_err(|e| format!("rule 5, reading {} failed: {e}", resource.id))?;
        if read.is_some() {
            return Err(format!(
                "rule 5, {} still reads back after remove",
                resource.id
            ));
        }
    }

    // 6. `check` codes carry the provider's name.
    let prefix = format!("{}/", provider.name());
    for d in provider.check(agent) {
        if !d.code.starts_with(&prefix) {
            return Err(format!(
                "rule 6, check code {} doesn't start with {prefix}",
                d.code
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{Diagnostic, Error, Resource, Result, Rights};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Flaw {
        None,
        Impure,
        SameId,
        NoLabel,
        NotOwned,
        Lossy,
        Appends,
        FailsSecondRemove,
        Lingers,
        ForeignCode,
    }

    /// Renders `/w/A.md` (the role) and `/w/B.md` (the host's home), with one flaw.
    struct Sample {
        flaw: Flaw,
        renders: AtomicUsize,
    }

    fn sample(flaw: Flaw) -> Sample {
        Sample {
            flaw,
            renders: AtomicUsize::new(0),
        }
    }

    impl Provider for Sample {
        fn name(&self) -> &str {
            "sample"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            let code = match self.flaw {
                Flaw::ForeignCode => "other/careful",
                _ => "sample/careful",
            };
            vec![Diagnostic::warning(code, "careful")]
        }
        fn owns(&self, _id: &str) -> bool {
            self.flaw != Flaw::NotOwned
        }
        fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
            let n = self.renders.fetch_add(1, Ordering::SeqCst);
            let file = |id: &str, label: &str, content: String| Resource {
                channel: None,
                id: id.into(),
                label: label.into(),
                content,
            };
            let mut role = agent.role.clone();
            if self.flaw == Flaw::Impure {
                role.push_str(&n.to_string());
            }
            let (second, label) = match self.flaw {
                Flaw::SameId => ("/w/A.md", "B.md"),
                Flaw::NoLabel => ("/w/B.md", ""),
                _ => ("/w/B.md", "B.md"),
            };
            Ok(vec![
                file("/w/A.md", "A.md", role),
                file(second, label, host.home.clone()),
            ])
        }
        fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
            let content = ctx.fs.read(id)?;
            Ok(match self.flaw {
                Flaw::Lossy => content.map(|c| c.trim().to_string()),
                _ => content,
            })
        }
        fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
            let content = match (self.flaw, ctx.fs.read(&resource.id)?) {
                (Flaw::Appends, Some(old)) => old + &resource.content,
                _ => resource.content.clone(),
            };
            ctx.fs.write(&resource.id, &content)
        }
        fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
            match self.flaw {
                Flaw::Lingers => Ok(()),
                Flaw::FailsSecondRemove if ctx.fs.read(id)?.is_none() => {
                    Err(Error::Message("already gone".into()))
                }
                _ => ctx.fs.remove(id, None),
            }
        }
    }

    fn agent() -> AgentSpec {
        AgentSpec {
            name: "reviewer".into(),
            provider: "sample".into(),
            model: None,
            workspace: Some("/w".into()),
            role: "Review.\n".into(),
            skills: vec![],
            tools: vec![],
            rights: Rights::default(),
            budget: None,
            ..Default::default()
        }
    }

    /// Two cases also show each gets a fresh file system: rule 1 finds no operations in the second.
    #[test]
    fn passes_a_provider_that_follows_every_rule() {
        let elsewhere = HostInfo {
            home: "/Users/me".into(),
            env: BTreeMap::from([("SAMPLE_DIR".to_string(), "/opt".to_string())]),
        };
        let cases = [
            Case::new("bare agent", agent()),
            Case::new("on another host", agent()).on(elsewhere),
        ];
        assert_eq!(check_all(&sample(Flaw::None), &cases), Ok(()));
        conformance(&sample(Flaw::None), &cases);
    }

    #[test]
    fn names_the_rule_a_provider_breaks() {
        let failures = [
            (Flaw::Impure, "rule 1, render must be pure"),
            (Flaw::SameId, "rule 2, /w/A.md is rendered twice"),
            (Flaw::NoLabel, "rule 2, /w/B.md has no label"),
            (Flaw::NotOwned, "rule 2, /w/A.md is not owned by sample"),
            (
                Flaw::Lossy,
                "rule 3, /w/A.md doesn't read back what was written",
            ),
            (
                Flaw::Appends,
                "rule 4, /w/A.md changed after a second identical write",
            ),
            (
                Flaw::FailsSecondRemove,
                "rule 5, removing /w/A.md failed: already gone",
            ),
            (
                Flaw::Lingers,
                "rule 5, /w/A.md still reads back after remove",
            ),
            (
                Flaw::ForeignCode,
                "rule 6, check code other/careful doesn't start with sample/",
            ),
        ];
        for (flaw, what) in failures {
            assert_eq!(
                check_all(&sample(flaw), &[Case::new("bare agent", agent())]),
                Err(format!("sample conformance, bare agent: {what}")),
                "{flaw:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "sample conformance, bare agent: rule 1, render must be pure")]
    fn panics_so_the_calling_test_fails() {
        conformance(&sample(Flaw::Impure), &[Case::new("bare agent", agent())]);
    }
}
