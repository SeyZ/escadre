//! Helpers providers share: detecting and listing a tool, and (M8) the files, paths, rights and
//! diagnostics of an agent kept in its workspace.

pub mod detect;
pub mod diagnostics;
pub mod dotenv;
pub mod grammar;
pub mod import;
pub mod inspect;
pub mod json_keys;
pub mod model;
pub mod paths;
pub mod rights;
pub mod skills;
pub mod toml_write;
pub mod values;
pub mod walk;
pub mod workspace;
