//! The contract every Escadre provider implements.
#![forbid(unsafe_code)]

mod blocks;
mod channels;
mod detect;
mod diagnostic;
mod error;
pub mod http;
pub mod kit;
mod listing;
pub mod plugin;
pub mod process;
mod provider;
mod secret;
mod spec;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use blocks::{BlockSyntax, block_id, read_block, remove_block, split_block_id, write_block};
pub use channels::{
    Capabilities, ChannelKind, ChannelSpec, ChannelSupport, ChannelTypeSupport, ListPaths, Support,
};
pub use detect::{DetectContext, Detection, Probe, Starter, VersionOutput, is_probe_name};
pub use diagnostic::{Diagnostic, Location, PathSegment, Severity};
pub use error::{Error, Result};
pub use listing::{ImportedAgent, ImportedRights, ImportedSecret, ListContext, Unsupported};
pub use provider::{
    Account, ChangeAction, DirEntry, EntryKind, FileSystem, HostInfo, InspectState, Provider,
    ProviderContext, ReadOnlyFs,
};
pub use secret::{Secret, mask, mask_pairs, values_of};
pub use spec::{
    AgentSpec, Budget, BuiltinRight, Resource, Right, Rights, SkillFile, SkillSpec, Sources,
    ToolSpec, Upload,
};
