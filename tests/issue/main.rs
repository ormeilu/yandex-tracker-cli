//! Issue commands: reads, writes, transport, links, worklogs and bulk changes.
//!
//! One test binary per area: fewer binaries link faster than one per file.

#[path = "../harness/mod.rs"]
mod harness;

mod bulk;
mod comment_from;
mod find;
mod issue_get;
mod link;
mod search_and_links;
mod subresources;
mod transport;
mod update;
mod worklog;
mod worklog_search;
mod writes;
