use escadre_provider::{Diagnostic, ProviderContext, Rights};

use crate::resolve::{ProviderResolver, ResolvedAgent};
use crate::rights::format_right;
use crate::state::{AgentState, RightsState, State, hash_content};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAction {
    Create,
    Update,
    Destroy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceAction {
    Create,
    Update,
    Delete,
}

/// What happened to a managed resource since the last apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outside {
    Changed,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Plus,
    Minus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Allow,
    Ask,
    Deny,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Allow, Level::Ask, Level::Deny];

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Allow => "allow",
            Level::Ask => "ask",
            Level::Deny => "deny",
        }
    }
}

impl RightsState {
    pub fn level(&self, level: Level) -> &[String] {
        match level {
            Level::Allow => &self.allow,
            Level::Ask => &self.ask,
            Level::Deny => &self.deny,
        }
    }

    pub fn from_rights(rights: &Rights) -> RightsState {
        let strings = |list: &[escadre_provider::Right]| list.iter().map(format_right).collect();
        RightsState {
            allow: strings(&rights.allow),
            ask: strings(&rights.ask),
            deny: strings(&rights.deny),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceChange {
    pub id: String,
    pub label: String,
    pub action: ResourceAction,
    pub outside: Option<Outside>,
    /// The content to write, for `Create` and `Update`.
    pub content: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RightsChange {
    pub sign: Sign,
    pub level: Level,
    pub right: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChange {
    pub agent: String,
    pub provider: String,
    pub action: AgentAction,
    /// A destroy of the previous provider's resources, run after the new provider's create.
    pub after_create: bool,
    pub rights: Vec<RightsChange>,
    pub resources: Vec<ResourceChange>,
    /// The rights to record, for `Create` and `Update`.
    pub next_rights: Option<RightsState>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Unchanged agents are left out.
    pub changes: Vec<AgentChange>,
}

pub struct PlanOutput {
    pub plan: Plan,
    /// `inspect` warnings and any errors; an error means the plan must not be applied.
    pub diagnostics: Vec<Diagnostic>,
}

/// `-` for strings that left a level (previous order), then `+` for strings that joined it (next order),
/// level by level: allow, ask, deny.
pub fn diff_rights(previous: &RightsState, next: &RightsState) -> Vec<RightsChange> {
    let mut changes = Vec::new();
    for level in Level::ALL {
        let (before, after) = (previous.level(level), next.level(level));
        for right in before.iter().filter(|r| !after.contains(r)) {
            changes.push(RightsChange {
                sign: Sign::Minus,
                level,
                right: right.clone(),
            });
        }
        for right in after.iter().filter(|r| !before.contains(r)) {
            changes.push(RightsChange {
                sign: Sign::Plus,
                level,
                right: right.clone(),
            });
        }
    }
    changes
}

/// Diffs the configured agents against state and what providers read back (spec §8).
/// Destroying everything is `compute_plan(&[], ..)`.
pub fn compute_plan(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    ctx: &ProviderContext,
) -> PlanOutput {
    let mut diagnostics = Vec::new();
    let mut changes = Vec::new();
    let mut after_create = Vec::new();

    for agent in agents {
        let name = &agent.spec.name;
        match agent.provider.inspect(&agent.spec, ctx) {
            Ok(found) => diagnostics.extend(found.into_iter().map(|mut d| {
                d.agent.get_or_insert_with(|| name.clone());
                d
            })),
            Err(error) => {
                diagnostics.push(error.into_diagnostic("provider/failed").with_agent(name))
            }
        }
        let previous = state.agents.get(name);
        let same_provider = previous.filter(|p| p.provider == agent.spec.provider);
        let next_rights = RightsState::from_rights(&agent.spec.rights);
        let mut resources = Vec::new();
        let mut blocked = false;

        for resource in &agent.resources {
            let actual = match agent.provider.read(&resource.id, ctx) {
                Ok(actual) => actual,
                Err(error) => {
                    diagnostics.push(error.into_diagnostic("provider/failed").with_agent(name));
                    blocked = true;
                    continue;
                }
            };
            let recorded = same_provider.and_then(|p| p.resources.get(&resource.id));
            // A switch may render ids the previous provider recorded: those are managed, not unmanaged.
            let managed = previous.is_some_and(|p| p.resources.contains_key(&resource.id));
            let (action, outside) = match (recorded, actual) {
                (Some(_), Some(actual)) if actual == resource.content => continue,
                (Some(_), None) => (ResourceAction::Update, Some(Outside::Deleted)),
                (Some(recorded), Some(actual)) if hash_content(&actual) != recorded.hash => {
                    (ResourceAction::Update, Some(Outside::Changed))
                }
                (Some(_), Some(_)) => (ResourceAction::Update, None),
                (None, None) => (ResourceAction::Create, None),
                (None, Some(_)) if managed => (ResourceAction::Create, None),
                (None, Some(_)) => {
                    diagnostics.push(
                        Diagnostic::error(
                            "resource/unmanaged",
                            format!(
                                "{} already exists and isn't managed by Escadre",
                                resource.label
                            ),
                        )
                        .with_fix(format!("remove it, or point {name} at an empty workspace"))
                        .with_agent(name)
                        .with_path(vec!["agents".into(), name.as_str().into()]),
                    );
                    blocked = true;
                    continue;
                }
            };
            resources.push(ResourceChange {
                id: resource.id.clone(),
                label: resource.label.clone(),
                action,
                outside,
                content: Some(resource.content.clone()),
            });
        }
        if let Some(previous) = same_provider {
            for (id, recorded) in &previous.resources {
                if !agent.resources.iter().any(|r| &r.id == id) {
                    resources.push(deleted(id, &recorded.label));
                }
            }
        }
        if blocked {
            continue;
        }

        let (action, rights) = match (previous, same_provider) {
            (None, _) => (
                AgentAction::Create,
                diff_rights(&RightsState::default(), &next_rights),
            ),
            (Some(previous), None) => {
                let keep: Vec<&str> = agent.resources.iter().map(|r| r.id.as_str()).collect();
                match destroy(name, previous, true, &keep, providers) {
                    Ok(change) => after_create.push(change),
                    Err(d) => {
                        diagnostics.push(*d);
                        continue;
                    }
                }
                (
                    AgentAction::Create,
                    diff_rights(&previous.rights, &next_rights),
                )
            }
            (Some(_), Some(previous)) => (
                AgentAction::Update,
                diff_rights(&previous.rights, &next_rights),
            ),
        };
        if action == AgentAction::Update && resources.is_empty() && rights.is_empty() {
            continue;
        }
        changes.push(AgentChange {
            agent: name.clone(),
            provider: agent.spec.provider.clone(),
            action,
            after_create: false,
            rights,
            resources,
            next_rights: Some(next_rights),
        });
    }

    changes.append(&mut after_create);
    for (name, previous) in &state.agents {
        if agents.iter().any(|a| &a.spec.name == name) {
            continue;
        }
        match destroy(name, previous, false, &[], providers) {
            Ok(change) => changes.push(change),
            Err(d) => diagnostics.push(*d),
        }
    }
    PlanOutput {
        plan: Plan { changes },
        diagnostics,
    }
}

fn deleted(id: &str, label: &str) -> ResourceChange {
    ResourceChange {
        id: id.to_string(),
        label: label.to_string(),
        action: ResourceAction::Delete,
        outside: None,
        content: None,
    }
}

/// Deletes every resource `previous` recorded except `keep`, through its provider, which must still be available.
fn destroy(
    name: &str,
    previous: &AgentState,
    after_create: bool,
    keep: &[&str],
    providers: &dyn ProviderResolver,
) -> Result<AgentChange, Box<Diagnostic>> {
    match providers.resolve(&previous.provider) {
        Ok(Some(_)) => Ok(AgentChange {
            agent: name.to_string(),
            provider: previous.provider.clone(),
            action: AgentAction::Destroy,
            after_create,
            rights: Vec::new(),
            resources: previous
                .resources
                .iter()
                .filter(|(id, _)| !keep.contains(&id.as_str()))
                .map(|(id, r)| deleted(id, &r.label))
                .collect(),
            next_rights: None,
        }),
        Ok(None) => Err(Box::new(unavailable(name, &previous.provider))),
        Err(error) => Err(Box::new(
            error.into_diagnostic("provider/failed").with_agent(name),
        )),
    }
}

/// `provider/unavailable` for a managed agent whose provider can't be found.
pub(crate) fn unavailable(agent: &str, provider: &str) -> Diagnostic {
    Diagnostic::error(
        "provider/unavailable",
        format!("provider \"{provider}\" isn't available for {agent}"),
    )
    .with_fix(format!(
        "install escadre-provider-{provider}, or remove {agent} from .escadre/state.json"
    ))
    .with_agent(agent)
}
