//! Issue commands.
//!
//! `find` takes both shapes on purpose: flags for the queries people actually
//! run, and `--yql` for everything else. YQL is a read-only search language —
//! the escape hatch widens what can be *read*, never what can be changed
//! (`docs/adr/0001-security-model.md`).

mod change;
mod check;
mod comment;
mod link;
mod search;
mod timing;
mod view;

use crate::cli::work::issue::change::{Changes, create, move_issues, transition_cmd, update};
use crate::cli::work::issue::check::check_write;
use crate::cli::work::issue::comment::comment_group;
use crate::cli::work::issue::link::link_write;
use crate::cli::work::issue::search::{count, find};
use crate::cli::work::issue::timing::{timer, timers, worklog_write};
use crate::cli::work::issue::view::{
    changelog, checklist, comments, get, links, remote_links, worklogs,
};
use crate::cli::write::{Gate, Intent, check};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use clap::{Args, Subcommand};

#[derive(Debug, Subcommand)]
pub enum IssueCommand {
    /// Show one or more issues: summary, fields, links and description.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_GET))]
    Get {
        /// Issue keys, e.g. PROJ-42. Prefix a key with a profile — `work/PROJ-42` —
        /// when two profiles can both see a queue with that key.
        #[arg(required = true, value_name = "KEY")]
        keys: Vec<String>,
        /// Comma-separated field list; accepts custom field keys.
        #[arg(long, value_delimiter = ',')]
        fields: Vec<String>,
    },
    /// Search for issues.
    ///
    /// Every other group here lists with `list` — queues, boards, fields,
    /// templates, projects. An agent that has learnt that spelling reaches for
    /// `issue list` too, and a "no such subcommand" for a verb the tool already
    /// uses everywhere else costs a round trip to discover nothing.
    #[command(visible_alias = "list", long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_FIND))]
    Find(FindCommand),
    /// Count matching issues without fetching them. The cheapest question here.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_COUNT))]
    Count(FindArgs),
    /// Show the links of an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_LINKS))]
    Links {
        key: String,
        /// Show the directional phrases accepted by `issue link add` (text only).
        #[arg(long)]
        relationships: bool,
    },
    /// Show the links from an issue to things outside Tracker.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_REMOTELINKS))]
    Remotelinks { key: String },
    /// Show what changed on an issue, and who changed it.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_CHANGELOG))]
    Changelog {
        key: String,
        /// How many recorded events to fetch.
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Show the comments of an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_COMMENTS))]
    Comments { key: String },
    /// Create an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_CREATE))]
    Create {
        #[arg(long, short = 'q')]
        queue: Option<String>,
        #[arg(long, short = 's')]
        summary: String,
        /// Description; `-` reads it from stdin.
        #[arg(long, short = 'd')]
        description: Option<String>,
        /// Read the description from a file instead.
        #[arg(long, value_name = "PATH", conflicts_with = "description")]
        description_file: Option<String>,
        /// Login, or `me`.
        #[arg(long)]
        assignee: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// Set any other field, custom ones included: --set type=bug.
        /// `me` in a field that holds people is your login.
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
    /// Change fields of one or more issues.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_UPDATE))]
    Update {
        /// Issues to change. More than one needs --yes.
        #[arg(required = true)]
        keys: Vec<String>,
        #[arg(long, short = 's')]
        summary: Option<String>,
        /// Replace the description; `-` reads it from stdin.
        #[arg(long, short = 'd')]
        description: Option<String>,
        /// Read the new description from a file instead.
        #[arg(long, value_name = "PATH", conflicts_with = "description")]
        description_file: Option<String>,
        /// Login, or `me`.
        #[arg(long)]
        assignee: Option<String>,
        /// Set any field, including custom ones: --set storyPoints=3.
        /// `me` in a field that holds people is your login.
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
        /// Hand the change to Tracker and print its id without waiting for it
        /// to finish. Several issues only.
        #[arg(long)]
        no_wait: bool,
    },
    /// Add a comment, or edit and remove one. Every verb here writes.
    ///
    /// A group with a bare form: `issue comment PROJ-1 "text"` is how this was
    /// spelled before there was anything to edit, it is in every allowlist
    /// people wrote, and breaking it to gain two subcommands would be a poor
    /// trade. `add` is the same thing said explicitly.
    #[command(args_conflicts_with_subcommands = true,
              long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_COMMENT))]
    Comment(CommentGroup),
    /// Show the worklog of an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_WORKLOGS))]
    Worklogs { key: String },
    /// Show the checklist of an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_CHECKLIST))]
    Checklist { key: String },
    /// Show the timers running on this machine. Reads nothing from Tracker.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_TIMERS))]
    Timers,
    /// Start, stop or drop a timer. `stop` records a worklog.
    #[command(subcommand, long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_TIMER))]
    Timer(TimerCommand),
    /// Record or remove time spent. Every verb here writes.
    #[command(subcommand, long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_WORKLOG))]
    Worklog(WorklogCommand),
    /// Change an issue's checklist. Every verb here writes.
    #[command(subcommand, long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_CHECK))]
    Check(CheckCommand),
    /// Link or unlink issues. Every verb here writes.
    #[command(subcommand, long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_LINK))]
    Link(LinkCommand),
    /// Move an issue to another queue. Its key changes, and nothing undoes it.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_MOVE))]
    Move {
        /// Issue keys. Several go in one request, to one queue.
        #[arg(required = true)]
        keys: Vec<String>,
        /// Queue to move them into.
        #[arg(long, short = 't')]
        to: String,
        /// Carry over fields the target queue does not define. Without this,
        /// Tracker drops them.
        #[arg(long)]
        keep_fields: bool,
        /// Start the issue at the target workflow's first status instead of
        /// keeping the one it has.
        #[arg(long)]
        initial_status: bool,
        /// Return the bulk change id instead of waiting for Tracker to finish.
        #[arg(long)]
        no_wait: bool,
    },
    /// Move an issue through a workflow transition.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_TRANSITION))]
    Transition {
        /// One issue key, or a key and a transition id; several keys need --to.
        #[arg(required = true)]
        keys: Vec<String>,
        /// Transition id. Required when naming more than one issue.
        #[arg(long, short = 't')]
        to: Option<String>,
        /// Resolution to close with. `dict list --kind resolutions` lists them.
        #[arg(long, short = 'r')]
        resolution: Option<String>,
        /// Any other field the transition needs: --set comment=text
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
        /// Return the bulk change id instead of waiting for Tracker to finish.
        #[arg(long)]
        no_wait: bool,
    },
}

/// A timer, which is local until it stops.
///
/// Tracker has no "started working" — only "worked this long" — so the start is
/// kept on this machine and turned into a worklog on `stop`. The whole group
/// writes, even the two verbs that only touch a local file: a host allowlists by
/// prefix, and a group holding both a read and a write cannot be allowed
/// without allowing the write. Reading is `issue timers`.
#[derive(Debug, Subcommand)]
pub enum TimerCommand {
    /// Start timing an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::TIMER_START))]
    Start { key: String },
    /// Stop timing it, and record the elapsed time as a worklog.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::TIMER_STOP))]
    Stop {
        key: String,
        /// What the time went on.
        #[arg(long, short = 'm')]
        comment: Option<String>,
    },
    /// Forget a running timer without recording anything.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::TIMER_CANCEL))]
    Cancel { key: String },
}

/// Writing to a worklog.
///
/// Reading it is `issue worklogs`, deliberately a different word rather than a
/// `list` under here: a host allowlists by command prefix, and a group holding
/// both a read and a write cannot be allowed without allowing the writes too.
#[derive(Debug, Subcommand)]
pub enum WorklogCommand {
    /// Record time spent on an issue.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WORKLOG_ADD))]
    Add {
        key: String,
        /// How long: 1h30m, 45m, 2d, or an ISO 8601 duration.
        duration: String,
        /// What the time went on.
        #[arg(long, short = 'm')]
        comment: Option<String>,
        /// When the work started, as a date or a timestamp. Defaults to now.
        #[arg(long)]
        start: Option<String>,
    },
    /// Correct an entry that is already recorded.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WORKLOG_EDIT))]
    Edit {
        key: String,
        /// Worklog id, from `issue worklogs`.
        id: String,
        /// The corrected duration.
        #[arg(long, short = 'd')]
        duration: Option<String>,
        /// The corrected comment.
        #[arg(long, short = 'm')]
        comment: Option<String>,
    },
    /// Remove one worklog entry.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::WORKLOG_DELETE))]
    Delete { key: String, id: String },
}

/// `issue comment`: a subcommand, or the bare form that predates them.
#[derive(Debug, Args)]
pub struct CommentGroup {
    #[command(subcommand)]
    command: Option<CommentCommand>,
    /// Issue to comment on.
    key: Option<String>,
    /// Comment body; `-` reads from stdin.
    text: Option<String>,
    /// Read the body from a file instead, or `-` for stdin.
    #[arg(long, value_name = "PATH", conflicts_with = "text")]
    from: Option<String>,
}

/// Editing comments. Reading them is `issue comments`.
#[derive(Debug, Subcommand)]
pub enum CommentCommand {
    /// Add a comment.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::ISSUE_COMMENT))]
    Add {
        key: String,
        /// Comment body; `-` reads from stdin.
        #[arg(required_unless_present = "from")]
        text: Option<String>,
        /// Read the body from a file instead, or `-` for stdin.
        #[arg(long, value_name = "PATH", conflicts_with = "text")]
        from: Option<String>,
    },
    /// Replace the text of a comment.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::COMMENT_EDIT))]
    Edit {
        key: String,
        /// Comment id, from `issue comments`.
        id: String,
        /// The new body in full; `-` reads from stdin.
        #[arg(required_unless_present = "from")]
        text: Option<String>,
        /// Read the new body from a file instead, or `-` for stdin.
        #[arg(long, value_name = "PATH", conflicts_with = "text")]
        from: Option<String>,
    },
    /// Remove a comment.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::COMMENT_DELETE))]
    Delete { key: String, id: String },
}

/// Writing to a checklist. Reading it is `issue checklist`.
#[derive(Debug, Subcommand)]
pub enum CheckCommand {
    /// Add a line to the checklist.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::CHECK_ADD))]
    Add {
        key: String,
        text: String,
        /// Login, or `me`.
        #[arg(long)]
        assignee: Option<String>,
        /// Deadline, as `2026-09-01`.
        #[arg(long)]
        deadline: Option<String>,
    },
    /// Tick a line off.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::CHECK_TICK))]
    Tick { key: String, id: String },
    /// Put a ticked line back.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::CHECK_UNTICK))]
    Untick { key: String, id: String },
    /// Remove a line.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::CHECK_DELETE))]
    Delete { key: String, id: String },
}

/// Writing links. Reading them is `issue links`.
#[derive(Debug, Subcommand)]
pub enum LinkCommand {
    /// Link two issues.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::LINK_ADD))]
    Add {
        key: String,
        /// Relationship from this issue to the other: relates, depends,
        /// is-dependent-by, subtask, parent, duplicates, is-duplicated-by,
        /// epic, has-epic.
        relation: String,
        /// The other issue.
        other: String,
    },
    /// Remove a link, by the link id `issue links` prints.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::LINK_DELETE))]
    Delete { key: String, id: String },
}

/// `find`: the shared filters, and what each row shows.
///
/// `--fields` is not on `count`, which prints a number and no rows.
#[derive(Debug, Args, Clone)]
pub struct FindCommand {
    #[command(flatten)]
    pub filter: FindArgs,
    /// Comma-separated fields for each row, as `issue get --fields` takes them;
    /// accepts custom field keys. Text output only.
    #[arg(long, value_delimiter = ',')]
    pub fields: Vec<String>,
}

/// Search arguments shared by `find` and `count`.
#[derive(Debug, Args, Clone)]
pub struct FindArgs {
    #[arg(long, short = 'q')]
    pub queue: Option<String>,
    /// Login, or `me`.
    #[arg(long, short = 'a')]
    pub assignee: Option<String>,
    #[arg(long, short = 's')]
    pub status: Option<String>,
    #[arg(long, value_delimiter = ',')]
    pub tags: Vec<String>,
    /// Only sub-issues of this parent issue key.
    #[arg(long)]
    pub parent: Option<String>,
    /// Only issues in this epic.
    #[arg(long)]
    pub epic: Option<String>,
    /// Only issues of this type, e.g. `bug`.
    #[arg(long = "type")]
    pub issue_type: Option<String>,
    /// Search summary, description and comments; repeat for alternative terms.
    #[arg(long)]
    pub text: Vec<String>,
    /// Raw Yandex Query Language filter. Read-only, like every other search.
    ///
    /// Conflicts with the flag filters on purpose: combining them would have to
    /// either silently drop half of what was asked for or invent an AND the
    /// caller did not write.
    #[arg(long, conflicts_with_all = ["queue", "assignee", "status", "tags", "parent", "epic", "issue_type", "text"])]
    pub yql: Option<String>,
    /// Rows per page.
    #[arg(long)]
    pub limit: Option<usize>,
    /// 1-based page number.
    #[arg(long, default_value_t = 1)]
    pub page: u32,
    /// Walk every page, up to --max.
    #[arg(long)]
    pub all: bool,
    /// Hard ceiling for --all; refuses rather than silently truncating.
    #[arg(long)]
    pub max: Option<usize>,
}

pub async fn run(command: &IssueCommand, session: &Session) -> ExitCode {
    match command {
        IssueCommand::Get { keys, fields } => get(keys, fields, session).await,
        IssueCommand::Find(command) => find(command, session).await,
        IssueCommand::Count(args) => count(args, session).await,
        IssueCommand::Links { key, relationships } => links(key, *relationships, session).await,
        IssueCommand::Remotelinks { key } => remote_links(key, session).await,
        IssueCommand::Comments { key } => comments(key, session).await,
        IssueCommand::Changelog { key, limit } => changelog(key, *limit, session).await,
        IssueCommand::Move {
            keys,
            to,
            keep_fields,
            initial_status,
            no_wait,
        } => move_issues(keys, to, *keep_fields, *initial_status, *no_wait, session).await,
        IssueCommand::Create {
            queue,
            summary,
            description,
            description_file,
            assignee,
            tags,
            set,
        } => {
            create(
                queue.as_deref(),
                &Changes {
                    summary: Some(summary),
                    description: description.as_deref(),
                    description_file: description_file.as_deref(),
                    assignee: assignee.as_deref(),
                    tags,
                    set,
                },
                session,
            )
            .await
        }
        IssueCommand::Update {
            keys,
            summary,
            description,
            description_file,
            assignee,
            set,
            no_wait,
        } => {
            update(
                keys,
                &Changes {
                    summary: summary.as_deref(),
                    description: description.as_deref(),
                    description_file: description_file.as_deref(),
                    assignee: assignee.as_deref(),
                    tags: &[],
                    set,
                },
                *no_wait,
                session,
            )
            .await
        }
        IssueCommand::Comment(group) => comment_group(group, session).await,
        IssueCommand::Transition {
            keys,
            to,
            resolution,
            set,
            no_wait,
        } => {
            transition_cmd(
                keys,
                to.as_deref(),
                resolution.as_deref(),
                set,
                *no_wait,
                session,
            )
            .await
        }
        IssueCommand::Worklogs { key } => worklogs(key, session).await,
        IssueCommand::Checklist { key } => checklist(key, session).await,
        IssueCommand::Timers => timers(session),
        IssueCommand::Timer(command) => timer(command, session).await,
        IssueCommand::Worklog(command) => worklog_write(command, session).await,
        IssueCommand::Check(command) => check_write(command, session).await,
        IssueCommand::Link(command) => link_write(command, session).await,
    }
}

/// The shape every deletion here shares: announce, gate, delete, say so.
///
/// Tracker has no undelete for any of these, and none of them is reported by
/// anything else afterwards, so the line printed at the end is the only record
/// the caller gets.
async fn delete_with_gate<F>(
    target: &str,
    id: &str,
    session: &Session,
    what: &str,
    delete: F,
) -> ExitCode
where
    F: for<'a> FnOnce(
        &'a crate::api::Client,
        &'a str,
        &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), crate::api::error::ApiError>> + 'a>,
    >,
{
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    let body = serde_json::json!({ "delete": id });
    let targets = [key.clone()];
    let intent = Intent {
        action: &format!("delete {what} {id} of {key}"),
        targets: &targets,
        body: &body,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    match delete(&client, &key, id).await {
        Ok(()) => {
            emit(&format!("{key} {what} {id} deleted\n"));
            ExitCode::Success
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

fn finish(rendered: Result<String, crate::render::RenderError>) -> ExitCode {
    match rendered {
        Ok(text) => {
            emit(&text);
            ExitCode::Success
        }
        Err(error) => report(&error, ExitCode::Failure),
    }
}

/// Read a body that may have been piped in: `-` means stdin.
///
/// Agents produce long text; making them quote it into an argument invites
/// mangling, and a shell argument is visible in `ps` besides.
fn body_text(raw: &str) -> Result<String, ExitCode> {
    if raw != "-" {
        return Ok(raw.to_owned());
    }
    read_from("-")
}

/// Text from a file, or from stdin for `-`: what `--from` means everywhere,
/// the Wiki commands included.
fn read_from(path: &str) -> Result<String, ExitCode> {
    if path == "-" {
        let mut text = String::new();
        return match std::io::Read::read_to_string(&mut std::io::stdin(), &mut text) {
            Ok(_) => Ok(text),
            Err(error) => Err(report(&error, ExitCode::Failure)),
        };
    }
    std::fs::read_to_string(path).map_err(|error| {
        report(
            &format!("could not read {path}: {error}"),
            ExitCode::Failure,
        )
    })
}

/// Resolve every target, and say whether one request could cover them all.
///
/// A bulk change is one request to one organisation, so a list that straddles
/// two profiles has to go the slow way round whatever the endpoint offers.
async fn resolve_all(
    targets: &[String],
    session: &Session,
) -> Result<(Vec<(crate::api::Client, String)>, bool), ExitCode> {
    let mut resolved = Vec::with_capacity(targets.len());
    for target in targets {
        match session.client_for(target).await {
            Ok(pair) => resolved.push(pair),
            Err(code) => return Err(code),
        }
    }

    let one_org = resolved.first().is_some_and(|(first, _)| {
        resolved
            .iter()
            .all(|(client, _)| client.org() == first.org())
    });
    Ok((resolved, one_org))
}
