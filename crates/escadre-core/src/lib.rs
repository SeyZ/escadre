//! Load, validate, plan and apply Escadre configurations.
#![deny(unsafe_code)]

mod ansi;
mod api;
mod apply;
mod channels;
mod commit;
mod create;
mod detect;
mod diagnostics;
mod drift;
mod edit;
mod fs;
mod git;
mod grammar;
mod handover;
mod hosts;
mod import;
mod imported;
mod init;
mod inputs;
mod load;
mod lock;
mod offline;
mod owners;
mod paths;
mod plan;
mod probe;
mod push;
mod render;
mod resolve;
mod rights;
mod schema;
mod secrets;
pub mod shown;
mod ssh;
mod state;
mod status;
mod store;
mod targets;
mod team;
mod yaml;

pub use api::{
    AccountTransport, AccountUse, Accounts, ApiAuth, ApiClient, ApiService, Connector, Registry,
    Sleeper, ThreadSleeper, account_id, accounts_in_use, base_url, id_in_account, request_url,
};
pub use apply::{ChangeReport, apply_plan, apply_plan_with, apply_through};
pub use commit::{Commit, commit_import};
pub use detect::{detect_account, detect_on};
pub use diagnostics::{format_diagnostic, has_errors};
pub use drift::{DriftItem, DriftKind, DriftOutput, detect_drift, detect_drift_with, render_drift};
pub use edit::{Field, NewEntry, Section, add_entries, scalar};
#[cfg(debug_assertions)]
pub use fs::JailedFs;
pub use fs::LocalFs;
pub use git::{
    GIT_ENV_ALLOWLIST, GitOutput, GitRunner, GitStore, RepoInfo, SpawnGit, check_git_version,
    check_remote, doctor_locked, git_line, repo_info, sanitize_line,
};
pub use grammar::{is_name, variables_in};
pub use handover::Handover;
pub use hosts::{HostPool, Hosts, display_label, known_hosts, located_id, provider_id};
pub use import::{
    Action, Candidate, Formatting, ImportInputs, ImportRequest, Preview, Writes, preview_import,
    render_applied, render_hint as render_import_hint, render_preview,
};
pub use imported::{imported_diagnostics, imported_view};
pub use init::{
    Found, STARTER_ROLE, STARTER_ROLE_PATH, create_files, detect_starters, existing, nested,
    render_example, render_init, starter_config,
};
pub use inputs::{INPUT_KEYS, inputs};
pub use load::{
    LoadOutcome, LoadedConfig, RawAgent, RawChannel, RawConfig, RawId, RawPerson, RawRights,
    RawState, RawTarget, RawTool, config_not_found, find_config, load_config, load_config_source,
    load_import_config, names_git_backend, parse_yaml,
};
pub use lock::{
    LockInfo, LockStatus, ProcFs, ProcessCheck, Ps, ShownLock, StateLock, force_unlock,
    force_unlock_with, force_unlocked, host_name, is_lock_id, lock_lost, lock_status, locked,
    machine_id, machine_id_from, no_lock, system_processes, takeover_status, unlock_mismatch, who,
};
pub use owners::{
    OWNERS_HEADER, OwnersLine, OwnersOutput, code_owners, render_owners, repository_root,
};
pub use plan::{
    AgentAction, AgentChange, Level, ListensChange, Outside, OwnershipChange, OwnershipKey,
    Placement, Plan, PlanInputs, PlanMode, PlanOutput, ResourceAction, ResourceChange,
    RightsChange, Sign, StaleHash, Summary, agent_placements, compute_plan, compute_plan_with,
    diff_rights, inspect_on,
};
pub use probe::{LocalProbe, VERSION_TIMEOUT};
pub use push::read_pushed;
pub use render::{
    Columns, plan_columns, render_apply_line, render_apply_summary, render_hint, render_plan,
    render_valid,
};
pub use resolve::{
    ProviderResolver, Render, Resolution, ResolvedAgent, by_location, core_order, resolve_config,
    resolve_config_with, strip_front_matter,
};
pub use rights::{format_right, parse_right};
pub use schema::config_json_schema;
pub use secrets::{
    KeyUse, Secrets, ValueMode, Values, config_keys, key_variables, known_values, parse_dotenv,
    plan_texts, referenced_names, resolve_values, state_keys, values_of_names, written_names,
};
pub use ssh::{
    ShowLine, SpawnSsh, SshFs, SshOutput, SshProbe, SshRunner, shell_quote, ssh_args, ssh_context,
    ssh_exit_args,
};
pub use state::{
    AgentState, Released, ResourceState, RetiringState, RightsState, State, hash_content,
    read_state, read_state_text, write_state,
};
pub use status::{AgentStatus, StatusLine, agent_statuses, render_status, status_exit_code};
pub use store::{
    LocalStore, Snapshot, StateStore, StoreSetup, Unlocked, config_files, open_store,
    shared_wording,
};
pub use targets::{BadHost, Host, ResolvedTarget, parse_host};
pub use team::{
    Audience, OwnerKind, Person, StateConfig, check_owner, owner_kind, owner_missing, same_owner,
    team_features,
};
