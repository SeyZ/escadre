//! The contract every Escadre provider implements.
#![forbid(unsafe_code)]

mod blocks;
mod channels;
mod diagnostic;
mod error;
pub mod http;
pub mod kit;
pub mod plugin;
mod provider;
mod secret;
mod spec;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use blocks::{BlockSyntax, block_id, read_block, remove_block, split_block_id, write_block};
pub use channels::{
    Capabilities, ChannelKind, ChannelSpec, ChannelSupport, ChannelTypeSupport, Support,
};
pub use diagnostic::{Diagnostic, Location, PathSegment, Severity};
pub use error::{Error, Result};
pub use provider::{Account, ChangeAction, FileSystem, HostInfo, Provider, ProviderContext};
pub use secret::{Secret, mask, values_of};
pub use spec::{
    AgentSpec, Budget, BuiltinRight, Resource, Right, Rights, SkillFile, SkillSpec, ToolSpec,
    Upload,
};
