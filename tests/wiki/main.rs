//! Wiki commands: pages, comments, attachments, grids and access.
//!
//! One test binary per area: fewer binaries link faster than one per file.

#[path = "../harness/mod.rs"]
mod harness;

mod access;
mod attachments;
mod clone;
mod comment_writes;
mod comments;
mod download;
mod find;
mod grid_writes;
mod grids;
mod pages;
mod upload;
mod writes;
