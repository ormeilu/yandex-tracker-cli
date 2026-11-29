//! Wiki commands: the pages of the Yandex Wiki next to the organisation's
//! Tracker, read through the same profile.
//!
//! The read verbs never write (`docs/adr/0007-yandex-wiki.md`). The writes —
//! create, update, append, delete, restore — are verbs of their own and pass
//! the same gate as Tracker's: profile and organisation announced first,
//! `--dry-run` honoured, page text from a file or stdin.

use std::path::PathBuf;

use clap::Subcommand;

mod access;
mod clone;
mod comments;
mod files;
mod grids;
mod pages;

use self::access::{Grantee, grant, regrant, revoke, show_access};
use self::clone::{clone_grid, clone_page, show_operation};
use self::comments::{comment, comments, delete_comment};
use self::files::{attachments, delete_attachment, download, upload};
use self::grids::{
    RowMove, cells_set, columns_add, columns_delete, columns_move, grid, grid_create, grid_delete,
    grid_update, grids, rows_add, rows_delete, rows_move,
};
use self::pages::{append, create, delete, find, get, list, place, resources, restore, update};

use crate::api::wiki::{CommentScope, GridQuery, slug_of};
use crate::cli::write::{Gate, Intent, check};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::{Format, RenderError, machine};

#[derive(Debug, Subcommand)]
pub enum WikiCommand {
    /// Show one page: its title and last change, then its text.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GET))]
    Get {
        /// The page's slug, or its address as copied from the browser.
        page: String,
        /// Emit only the original markup for editing; redirect stdout to a file.
        #[arg(long, conflicts_with_all = ["format", "full"])]
        source: bool,
    },
    /// List the pages under one.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_LIST))]
    List {
        /// The page's slug, or its address.
        page: String,
        /// Where the previous page of this listing ended, as its tally named it.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Search pages and files.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_FIND))]
    Find {
        /// Words to look for.
        text: String,
        /// Only pages, or only attached files.
        #[arg(long = "type", value_parser = ["page", "file"])]
        kind: Option<String>,
        /// Which page of hits, from 1; the Wiki's search stops at 500.
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    /// Show a page's comments.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_COMMENTS))]
    Comments {
        /// The page's slug, or its address.
        page: String,
        /// Every post in one comment's thread, by the comment's id.
        #[arg(long, conflicts_with = "status")]
        thread: Option<u64>,
        /// Only resolved, or only unresolved, comments.
        #[arg(long, value_parser = ["resolved", "unresolved"])]
        status: Option<String>,
        /// Where the previous page of this listing ended, as its tally named it.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// List a page's attachments.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_ATTACHMENTS))]
    Attachments {
        /// The page's slug, or its address.
        page: String,
        /// Where the previous page of this listing ended, as its tally named it.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// List the grids — dynamic tables — on a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GRIDS))]
    Grids {
        /// The page's slug, or its address.
        page: String,
        /// Where the previous page of this listing ended, as its tally named it.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show one grid: its columns, then its rows.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GRID))]
    Grid {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        /// Only matching rows, in the Wiki's syntax: `[slug] ~ text AND [n] < 3`.
        #[arg(long)]
        filter: Option<String>,
        /// Order of the rows: `slug, -other`.
        // A descending sort starts with `-`, which is the Wiki's syntax, not a
        // flag of ours.
        #[arg(long, allow_hyphen_values = true)]
        sort: Option<String>,
        /// Only these columns, by slug, comma-separated.
        #[arg(long)]
        columns: Option<String>,
        /// Only these rows, by id, comma-separated.
        #[arg(long)]
        rows: Option<String>,
        /// The grid as it was at this revision.
        #[arg(long)]
        revision: Option<u64>,
    },
    /// List what a page holds: files and grids together.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_RESOURCES))]
    Resources {
        /// The page's slug, or its address.
        page: String,
        /// Only files, or only grids.
        #[arg(long = "type", value_parser = ["attachment", "grid"])]
        kind: Option<String>,
        /// Only those whose name or title matches.
        #[arg(long)]
        query: Option<String>,
        /// Where the previous page of this listing ended, as its tally named it.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Create a page; its parent is whatever the slug's path says.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_CREATE))]
    Create {
        /// Where the page goes: users/me/notes, or an address.
        page: String,
        #[arg(long, short = 't')]
        title: String,
        /// The page's text: a file, or `-` for stdin.
        #[arg(long, value_name = "PATH")]
        from: Option<String>,
        /// Do not notify subscribers.
        #[arg(long)]
        silent: bool,
    },
    /// Replace a page's text, or retitle it.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_UPDATE))]
    Update {
        /// The page's slug, or its address.
        page: String,
        #[arg(long, short = 't')]
        title: Option<String>,
        /// The page's new text in full: a file, or `-` for stdin.
        #[arg(long, value_name = "PATH")]
        from: Option<String>,
        /// Fold in edits made since, rather than be refused over them.
        #[arg(long)]
        merge: bool,
        /// Do not notify subscribers.
        #[arg(long)]
        silent: bool,
    },
    /// Add text to a page: at the bottom, the top, or an anchor.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_APPEND))]
    Append {
        /// The page's slug, or its address.
        page: String,
        /// The text to add: a file, or `-` for stdin.
        #[arg(long, value_name = "PATH")]
        from: String,
        /// At the top rather than the bottom.
        #[arg(long, conflicts_with = "anchor")]
        top: bool,
        /// At this anchor in the page, such as #deploy.
        #[arg(long)]
        anchor: Option<String>,
        /// Do not notify subscribers.
        #[arg(long)]
        silent: bool,
    },
    /// Delete a page, printing the token that restores it.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_DELETE))]
    Delete {
        /// The page's slug, or its address.
        page: String,
        /// Its subpages too. Needs --yes.
        #[arg(long)]
        recursive: bool,
    },
    /// Restore a deleted page by the token its deletion printed.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_RESTORE))]
    Restore { token: String },
    /// Comment on a page, or reply to a comment.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_COMMENT))]
    Comment {
        /// The page's slug, or its address.
        page: String,
        /// The comment; `-` reads it from stdin.
        #[arg(required_unless_present = "from")]
        text: Option<String>,
        /// Read the comment from a file instead, or `-` for stdin.
        #[arg(long, value_name = "PATH", conflicts_with = "text")]
        from: Option<String>,
        /// Reply to this comment, by its id.
        #[arg(long, value_name = "ID")]
        reply_to: Option<u64>,
        /// The passage of the page the comment is about.
        #[arg(long)]
        quote: Option<String>,
    },
    /// Delete a comment. There is no undo, so it needs --yes.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_DELETE_COMMENT))]
    DeleteComment {
        /// The page's slug, or its address.
        page: String,
        /// The comment's id, as `wiki comments` shows it.
        comment: u64,
    },
    /// Show who can read and edit a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_ACCESS))]
    Access {
        /// The page's slug, or its address.
        page: String,
    },
    /// Give a user or a group a role on a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GRANT))]
    #[command(group(clap::ArgGroup::new("who").required(true).multiple(false)))]
    Grant {
        /// The page's slug, or its address.
        page: String,
        /// `reader`, `editor`, `extra_editor` (may also manage access) or `author`.
        #[arg(long, value_parser = ["reader", "editor", "extra_editor", "author"])]
        role: String,
        /// A login; its Yandex ID is looked up in Tracker.
        #[arg(long, group = "who")]
        user: Option<String>,
        /// A user's Yandex ID: Tracker's `passportUid`, not its `uid`.
        #[arg(long, group = "who")]
        uid: Option<String>,
        /// A user's Yandex Cloud id.
        #[arg(long, group = "who", value_name = "ID")]
        cloud_uid: Option<String>,
        /// A group, as SOURCE:ID; the source is dir, cloud, com or staff.
        #[arg(long, group = "who", value_name = "SOURCE:ID")]
        group: Option<String>,
        /// Keep the role off the subpages.
        #[arg(long)]
        no_inherit: bool,
        /// Allow a change that could lock you yourself out of the page.
        #[arg(long)]
        allow_selflock: bool,
    },
    /// Change a grant's role, or whether subpages inherit it.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_REGRANT))]
    Regrant {
        /// The page's slug, or its address.
        page: String,
        /// The grant's id, as `wiki access` lists it.
        access: String,
        #[arg(long, value_parser = ["reader", "editor", "extra_editor", "author"])]
        role: Option<String>,
        #[arg(long, value_parser = ["inherited", "not_inherited"])]
        inheritance: Option<String>,
        /// Allow a change that could lock you yourself out of the page.
        #[arg(long)]
        allow_selflock: bool,
    },
    /// Remove a grant, or every personal grant on a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_REVOKE))]
    Revoke {
        /// The page's slug, or its address.
        page: String,
        /// The grant's id, as `wiki access` lists it.
        #[arg(required_unless_present = "all")]
        access: Option<String>,
        /// Every personal grant on the page. Needs --yes.
        #[arg(long, conflicts_with = "access")]
        all: bool,
        /// Allow a change that could lock you yourself out of the page.
        #[arg(long)]
        allow_selflock: bool,
    },
    /// Copy a page to a new address, and wait for the copy.
    #[command(name = "clone", long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_CLONE))]
    ClonePage {
        /// The page's slug, or its address.
        page: String,
        /// Where the copy goes; a page there already is a refusal.
        target: String,
        /// The copy's title, when it should not keep the original's.
        #[arg(long, short = 't')]
        title: Option<String>,
        /// Subscribe to the copy.
        #[arg(long)]
        subscribe: bool,
        /// Print the operation and return, rather than wait for the copy.
        #[arg(long)]
        no_wait: bool,
    },
    /// Copy a grid onto a page, and wait for the copy.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_CLONE_GRID))]
    CloneGrid {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        /// The page the copy goes on; created if it is not there.
        target: String,
        #[arg(long, short = 't')]
        title: Option<String>,
        /// Copy the rows too, not only the columns.
        #[arg(long)]
        with_data: bool,
        /// Print the operation and return, rather than wait for the copy.
        #[arg(long)]
        no_wait: bool,
    },
    /// Show where a clone has got to.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_OPERATION))]
    Operation {
        /// `clone` for a page, `clone_inline_grid` for a grid.
        #[arg(value_parser = ["clone", "clone_inline_grid"])]
        kind: String,
        id: String,
    },
    /// Create an empty grid on a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GRID_CREATE))]
    CreateGrid {
        /// The page's slug, or its address.
        page: String,
        #[arg(long, short = 't')]
        title: String,
    },
    /// Retitle a grid, or set the order its rows show in.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GRID_UPDATE))]
    UpdateGrid {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        #[arg(long, short = 't')]
        title: Option<String>,
        /// Default order: slug:asc,other:desc.
        #[arg(long, value_name = "SLUG:DIR,...")]
        sort: Option<String>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Delete a grid. There is no undo, so it needs --yes.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_GRID_DELETE))]
    DeleteGrid {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
    },
    /// Add rows from JSON: an array of objects keyed by column slug.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_ROWS_ADD))]
    RowsAdd {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        /// The rows as JSON: a file, or `-` for stdin.
        #[arg(long, value_name = "PATH")]
        from: String,
        /// Put them after this row.
        #[arg(long, value_name = "ROW", conflicts_with = "position")]
        after: Option<String>,
        /// Put them at this position, from 0.
        #[arg(long)]
        position: Option<u64>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Delete rows by id. There is no undo, so it needs --yes.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_ROWS_DELETE))]
    RowsDelete {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        #[arg(required = true, value_name = "ROW")]
        rows: Vec<String>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Move a row — and the rows after it, with --count.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_ROWS_MOVE))]
    RowsMove {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        row: String,
        /// After this row.
        #[arg(
            long,
            value_name = "ROW",
            conflicts_with = "position",
            required_unless_present = "position"
        )]
        after: Option<String>,
        /// To this position, from 0.
        #[arg(long)]
        position: Option<u64>,
        /// How many rows to move, starting with this one.
        #[arg(long)]
        count: Option<u64>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Add columns from JSON: an array of column definitions.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_COLUMNS_ADD))]
    ColumnsAdd {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        /// The columns as JSON: a file, or `-` for stdin.
        #[arg(long, value_name = "PATH")]
        from: String,
        /// Put them at this position, from 0.
        #[arg(long)]
        position: Option<u64>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Delete columns by slug. There is no undo, so it needs --yes.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_COLUMNS_DELETE))]
    ColumnsDelete {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        #[arg(required = true, value_name = "SLUG")]
        columns: Vec<String>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Move a column to a position.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_COLUMNS_MOVE))]
    ColumnsMove {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        column: String,
        /// Where to, from 0.
        #[arg(long)]
        position: u64,
        /// How many columns to move, starting with this one.
        #[arg(long)]
        count: Option<u64>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Set cells: --set ROW:SLUG=VALUE, as many as needed.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_CELLS_SET))]
    CellsSet {
        /// The grid's id, as `wiki grids` lists it.
        grid: String,
        #[arg(long = "set", value_name = "ROW:SLUG=VALUE", required = true)]
        set: Vec<String>,
        /// The revision the change is made against; read first when omitted.
        #[arg(long)]
        revision: Option<String>,
    },
    /// Attach files to a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_UPLOAD))]
    Upload {
        /// The page's slug, or its address.
        page: String,
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
    },
    /// Delete a file attached to a page. There is no undo, so it needs --yes.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_DELETE_ATTACHMENT))]
    DeleteAttachment {
        /// The page's slug, or its address.
        page: String,
        /// The file's id or name, as `wiki attachments` lists them.
        file: String,
    },
    /// Download one file attached to a page.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WIKI_DOWNLOAD))]
    Download {
        /// The page's slug or address — or the file's own, `<slug>/.files/<name>`.
        page: String,
        /// The file's id or name, as `wiki attachments` lists them; not needed
        /// when the first argument is the file's address.
        file: Option<String>,
        /// Directory to write into.
        #[arg(long, short = 'o')]
        out: PathBuf,
        /// Overwrite a file that is already there.
        #[arg(long)]
        force: bool,
    },
}

#[allow(
    clippy::too_many_lines,
    reason = "one arm per verb; splitting the dispatch would only hide the list"
)]
pub async fn run(command: &WikiCommand, session: &Session) -> ExitCode {
    match command {
        WikiCommand::Get { page, source } => get(page, *source, session).await,
        WikiCommand::List { page, cursor } => list(page, cursor.as_deref(), session).await,
        WikiCommand::Find { text, kind, page } => find(text, kind.as_deref(), *page, session).await,
        WikiCommand::Comments {
            page,
            thread,
            status,
            cursor,
        } => {
            let scope = match thread {
                Some(comment) => CommentScope::Thread(*comment),
                None => CommentScope::Page {
                    status: status.as_deref(),
                },
            };
            comments(page, scope, cursor.as_deref(), session).await
        }
        WikiCommand::Attachments { page, cursor } => {
            attachments(page, cursor.as_deref(), session).await
        }
        WikiCommand::Grids { page, cursor } => grids(page, cursor.as_deref(), session).await,
        WikiCommand::Grid {
            grid: id,
            filter,
            sort,
            columns,
            rows,
            revision,
        } => {
            let query = GridQuery {
                filter: filter.as_deref(),
                sort: sort.as_deref(),
                columns: columns.as_deref(),
                rows: rows.as_deref(),
                revision: *revision,
            };
            grid(id, query, session).await
        }
        WikiCommand::Resources {
            page,
            kind,
            query,
            cursor,
        } => {
            resources(
                page,
                kind.as_deref(),
                query.as_deref(),
                cursor.as_deref(),
                session,
            )
            .await
        }
        WikiCommand::Create {
            page,
            title,
            from,
            silent,
        } => create(page, title, from.as_deref(), *silent, session).await,
        WikiCommand::Update {
            page,
            title,
            from,
            merge,
            silent,
        } => {
            update(
                page,
                title.as_deref(),
                from.as_deref(),
                *merge,
                *silent,
                session,
            )
            .await
        }
        WikiCommand::Append {
            page,
            from,
            top,
            anchor,
            silent,
        } => append(page, from, place(*top, anchor.as_deref()), *silent, session).await,
        WikiCommand::Delete { page, recursive } => delete(page, *recursive, session).await,
        WikiCommand::Restore { token } => restore(token, session).await,
        WikiCommand::Comment {
            page,
            text,
            from,
            reply_to,
            quote,
        } => {
            // clap keeps the argument and `--from` from arriving together.
            let said = match (text.as_deref(), from.as_deref()) {
                (_, Some(path)) => content(path),
                (Some("-"), None) => content("-"),
                (Some(text), None) => Ok(text.to_owned()),
                (None, None) => Ok(String::new()),
            };
            match said {
                Ok(said) => comment(page, &said, *reply_to, quote.as_deref(), session).await,
                Err(code) => code,
            }
        }
        WikiCommand::DeleteComment { page, comment } => {
            delete_comment(page, *comment, session).await
        }
        WikiCommand::Access { page } => show_access(page, session).await,
        WikiCommand::Grant {
            page,
            role,
            user,
            uid,
            cloud_uid,
            group,
            no_inherit,
            allow_selflock,
        } => {
            let who = match (user, uid, cloud_uid, group) {
                (Some(login), ..) => Grantee::Login(login),
                (_, Some(uid), ..) => Grantee::Uid(uid),
                (_, _, Some(id), _) => Grantee::CloudUid(id),
                (.., Some(group)) => Grantee::Group(group),
                _ => {
                    return report(
                        &"name who: --user, --uid, --cloud-uid or --group",
                        ExitCode::ConfirmationRequired,
                    );
                }
            };
            grant(page, role, who, *no_inherit, *allow_selflock, session).await
        }
        WikiCommand::Regrant {
            page,
            access,
            role,
            inheritance,
            allow_selflock,
        } => {
            let body = match (role, inheritance) {
                (None, None) => {
                    return report(
                        &"nothing to change: pass --role, --inheritance, or both",
                        ExitCode::ConfirmationRequired,
                    );
                }
                (role, inheritance) => {
                    let mut body = serde_json::json!({});
                    if let Some(role) = role {
                        body["role"] = serde_json::Value::String(role.clone());
                    }
                    if let Some(inheritance) = inheritance {
                        body["inheritance"] = serde_json::Value::String(inheritance.clone());
                    }
                    body
                }
            };
            regrant(page, access, &body, *allow_selflock, session).await
        }
        WikiCommand::Revoke {
            page,
            access,
            all: _,
            allow_selflock,
        } => revoke(page, access.as_deref(), *allow_selflock, session).await,
        WikiCommand::ClonePage {
            page,
            target,
            title,
            subscribe,
            no_wait,
        } => {
            let mut body = serde_json::json!({});
            if let Some(title) = title {
                body["title"] = serde_json::Value::String(title.clone());
            }
            if *subscribe {
                body["subscribe_me"] = serde_json::Value::Bool(true);
            }
            clone_page(page, target, body, *no_wait, session).await
        }
        WikiCommand::CloneGrid {
            grid,
            target,
            title,
            with_data,
            no_wait,
        } => {
            let mut body = serde_json::json!({});
            if let Some(title) = title {
                body["title"] = serde_json::Value::String(title.clone());
            }
            if *with_data {
                body["with_data"] = serde_json::Value::Bool(true);
            }
            clone_grid(grid, target, body, *no_wait, session).await
        }
        WikiCommand::Operation { kind, id } => {
            let operation = crate::api::wiki::WikiOperation {
                id: id.clone(),
                kind: kind.clone(),
            };
            show_operation(&operation, session).await
        }
        WikiCommand::CreateGrid { page, title } => grid_create(page, title, session).await,
        WikiCommand::UpdateGrid {
            grid,
            title,
            sort,
            revision,
        } => {
            grid_update(
                grid,
                title.as_deref(),
                sort.as_deref(),
                revision.as_deref(),
                session,
            )
            .await
        }
        WikiCommand::DeleteGrid { grid } => grid_delete(grid, session).await,
        WikiCommand::RowsAdd {
            grid,
            from,
            after,
            position,
            revision,
        } => {
            let mut place = serde_json::json!({});
            if let Some(after) = after {
                place["after_row_id"] = serde_json::Value::String(after.clone());
            }
            if let Some(position) = position {
                place["position"] = serde_json::json!(position);
            }
            rows_add(grid, from, place, revision.as_deref(), session).await
        }
        WikiCommand::RowsDelete {
            grid,
            rows,
            revision,
        } => rows_delete(grid, rows, revision.as_deref(), session).await,
        WikiCommand::RowsMove {
            grid,
            row,
            after,
            position,
            count,
            revision,
        } => {
            let to = RowMove {
                after: after.as_deref(),
                position: *position,
                count: *count,
            };
            rows_move(grid, row, to, revision.as_deref(), session).await
        }
        WikiCommand::ColumnsAdd {
            grid,
            from,
            position,
            revision,
        } => columns_add(grid, from, *position, revision.as_deref(), session).await,
        WikiCommand::ColumnsDelete {
            grid,
            columns,
            revision,
        } => columns_delete(grid, columns, revision.as_deref(), session).await,
        WikiCommand::ColumnsMove {
            grid,
            column,
            position,
            count,
            revision,
        } => {
            columns_move(
                grid,
                column,
                *position,
                *count,
                revision.as_deref(),
                session,
            )
            .await
        }
        WikiCommand::CellsSet {
            grid,
            set,
            revision,
        } => cells_set(grid, set, revision.as_deref(), session).await,
        WikiCommand::Upload { page, files } => upload(page, files, session).await,
        WikiCommand::DeleteAttachment { page, file } => {
            delete_attachment(page, file, session).await
        }
        WikiCommand::Download {
            page,
            file,
            out,
            force,
        } => download(page, file.as_deref(), out, *force, session).await,
    }
}

/// A page's text for a write: from a file, or `-` for stdin — never from an
/// argument, where a runbook would have to survive shell quoting.
fn content(from: &str) -> Result<String, ExitCode> {
    if from == "-" {
        let mut text = String::new();
        return match std::io::Read::read_to_string(&mut std::io::stdin(), &mut text) {
            Ok(_) => Ok(text),
            Err(error) => Err(report(&error, ExitCode::Failure)),
        };
    }
    std::fs::read_to_string(from)
        .map_err(|error| report(&format!("cannot read {from}: {error}"), ExitCode::Failure))
}

/// Announce the write and apply `--dry-run` and `--yes`, before any request:
/// a dry run of a write under a page does not even look the page up.
fn gated(
    action: &str,
    body: &serde_json::Value,
    confirm: bool,
    session: &Session,
) -> Option<ExitCode> {
    let intent = Intent {
        action,
        targets: &[],
        body,
        always_confirm: confirm,
    };
    match check(&intent, session) {
        Gate::Proceed => None,
        Gate::Stop(code) => Some(code),
    }
}

fn failed(error: &crate::api::error::ApiError) -> ExitCode {
    report(error, error.exit_code())
}

/// `1 row`, `3 rows`.
fn counted(count: usize, what: &str) -> String {
    if count == 1 {
        format!("1 {what}")
    } else {
        format!("{count} {what}s")
    }
}

/// The profile's list length, within the 1..100 the Wiki's listings accept.
fn page_size(session: &Session) -> u32 {
    u32::try_from(session.display().limit.clamp(1, 100)).unwrap_or(100)
}

/// The slug a command was given, or the refusal to guess one.
fn named(page: &str) -> Result<String, ExitCode> {
    let slug = slug_of(page);
    if slug.is_empty() {
        return Err(report(
            &format!(
                "`{page}` names no page: pass a slug such as users/me/notes, or the page's address"
            ),
            ExitCode::ConfirmationRequired,
        ));
    }
    Ok(slug)
}

/// What a write did: a line for a person, or under `-f json` or `toon` the same
/// facts as one object, so a script takes an id or a recovery token without
/// parsing a sentence.
fn done(session: &Session, text: String, facts: &serde_json::Value) -> ExitCode {
    finish(match session.render.format {
        Format::Text => Ok(text),
        Format::JsonRaw => machine(facts, Format::Json),
        other => machine(facts, other),
    })
}

fn finish(rendered: Result<String, RenderError>) -> ExitCode {
    match rendered {
        Ok(text) => {
            emit(&text);
            ExitCode::Success
        }
        Err(error) => report(&error, ExitCode::Failure),
    }
}
