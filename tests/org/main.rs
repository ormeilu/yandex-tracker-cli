//! Organisation entities: boards, queues, components, dictionaries, users and fields.
//!
//! One test binary per area: fewer binaries link faster than one per file.

#[path = "../harness/mod.rs"]
mod harness;

mod board;
mod component;
mod dict;
mod entities;
mod field;
mod me;
mod portfolio;
mod queue;
mod queue_rights;
mod queue_workflows;
mod user;
