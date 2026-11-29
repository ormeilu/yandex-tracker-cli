//! The binary's own behaviour: help text, sign-in, the plugin and the skill files.
//!
//! One test binary per area: fewer binaries link faster than one per file.

#[path = "../harness/mod.rs"]
mod harness;

mod cli;
mod help;
mod login;
mod plugin;
mod sign_in;
mod skill;
