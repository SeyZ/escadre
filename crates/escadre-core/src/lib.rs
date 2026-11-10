//! Load, validate, plan and apply Escadre configurations.
#![forbid(unsafe_code)]

mod ansi;
mod diagnostics;
mod load;
mod schema;
mod yaml;

pub use diagnostics::{format_diagnostic, has_errors};
pub use load::{
    LoadOutcome, LoadedConfig, RawAgent, RawConfig, RawRights, RawTool, config_not_found,
    find_config, load_config,
};
pub use schema::config_json_schema;
