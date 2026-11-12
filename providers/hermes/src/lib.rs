//! The `hermes` provider: an agent is one named Hermes profile, `~/.hermes/profiles/<agent>`.
//! Escadre writes the profile's persona, its own blocks of `config.yaml` and `.env`, and the
//! agent's skills. It never runs `hermes` and never starts its gateway.
#![forbid(unsafe_code)]

pub mod yaml;
