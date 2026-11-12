//! Community providers: executables named `escadre-provider-<name>` that speak JSON-RPC 2.0,
//! one JSON object per line, on stdin and stdout.
//!
//! A provider author implements [`Provider`](crate::Provider) and calls [`serve`] from `main`.
//! Escadre talks to it through [`ExternalProvider`]. Write logs to stderr: stdout carries the
//! protocol, and Escadre masks secret values in every stderr line before showing it.

mod client;
mod serve;
mod wire;

pub use client::{ExternalProvider, SpawnError, StderrSink};
pub use serve::{serve, serve_io};

/// The protocol version both ends speak.
pub const PROTOCOL: u64 = 1;

#[cfg(test)]
mod tests;
