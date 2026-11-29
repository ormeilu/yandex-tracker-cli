//! The values a write is allowed to take.
//!
//! Everything else in this tool answers what *is*; this answers what *may be*.
//! `issue create --type` and `issue update --set priority=…` are otherwise
//! written on faith and judged by Tracker, which refuses with a message about a
//! field the caller was never shown a list for.
//!
//! Read-only, and organisation-wide unless `--queue` narrows it. A queue says
//! which issue types it has and which resolutions each type closes with, so
//! those two narrow; it says nothing about priorities, so they stay the whole
//! organisation's list and the heading says so rather than implying more.

use clap::{Subcommand, ValueEnum};

use crate::api::Dictionary;
use crate::api::models::DictEntry;
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::{Format, dict as render, machine};

#[derive(Debug, Subcommand)]
pub enum DictCommand {
    /// List the values issues can take.
    #[command(long_about = crate::cli::docs::help::md(crate::cli::docs::help::DICT_LIST))]
    List {
        /// One dictionary instead of all four.
        #[arg(long, value_enum)]
        kind: Option<Kind>,
        /// Narrow types and resolutions to what this queue uses.
        #[arg(long, short = 'q')]
        queue: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Kind {
    Types,
    Priorities,
    Statuses,
    Resolutions,
}

impl From<Kind> for Dictionary {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Types => Self::Types,
            Kind::Priorities => Self::Priorities,
            Kind::Statuses => Self::Statuses,
            Kind::Resolutions => Self::Resolutions,
        }
    }
}

pub async fn run(command: &DictCommand, session: &Session) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    let DictCommand::List { kind, queue } = command;

    // All four by default, and sequentially. The whole point of the command is
    // to be the one call an agent makes before writing anything, and four small
    // responses in one answer beat four round trips to discover the same thing.
    let wanted: Vec<Dictionary> = match kind {
        Some(kind) => vec![(*kind).into()],
        None => Dictionary::ALL.to_vec(),
    };

    // Asked for only when a list it narrows was asked for: `--kind priorities`
    // with a queue is one request, not two.
    let narrowing = match queue {
        Some(queue)
            if wanted
                .iter()
                .any(|kind| matches!(kind, Dictionary::Types | Dictionary::Resolutions)) =>
        {
            match client.queue_blueprint(queue).await {
                Ok(blueprint) => Some(QueueValues::of(&blueprint)),
                Err(error) => {
                    let code = error.exit_code();
                    return report(&error, code);
                }
            }
        }
        _ => None,
    };

    let mut sections: Vec<(Dictionary, Vec<DictEntry>)> = Vec::with_capacity(wanted.len());
    for kind in wanted {
        match client.dictionary(kind).await {
            Ok(mut entries) => {
                if let Some(values) = &narrowing {
                    values.narrow(kind, &mut entries);
                }
                sections.push((kind, entries));
            }
            Err(error) => {
                let code = error.exit_code();
                return report(&error, code);
            }
        }
    }

    let rendered = match session.render.format {
        Format::Text => Ok(match queue {
            Some(queue) => render::many_in_queue(queue, &sections, &session.render),
            None => render::many(&sections, &session.render),
        }),
        other => {
            // Machine output is keyed by dictionary rather than concatenated:
            // `bug` the issue type and `bug` the anything-else are only telling
            // apart by which list they came from.
            let keyed: serde_json::Map<String, serde_json::Value> = sections
                .iter()
                .map(|(kind, entries)| {
                    (
                        kind.label().to_owned(),
                        serde_json::to_value(entries).unwrap_or(serde_json::Value::Null),
                    )
                })
                .collect();
            machine(
                &keyed,
                if other == Format::JsonRaw {
                    Format::Json
                } else {
                    other
                },
            )
        }
    };

    match rendered {
        Ok(text) => {
            emit(&text);
            ExitCode::Success
        }
        Err(error) => report(&error, ExitCode::Failure),
    }
}

/// The type and resolution keys a queue is configured with.
struct QueueValues {
    types: Vec<String>,
    resolutions: Vec<String>,
}

impl QueueValues {
    fn of(blueprint: &crate::api::Blueprint) -> Self {
        let mut types = Vec::new();
        let mut resolutions = Vec::new();
        for entry in &blueprint.issue_types {
            if let Some(key) = entry.get("issueType").and_then(serde_json::Value::as_str) {
                types.push(key.to_owned());
            }
            let keys = entry
                .get("resolutions")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str);
            for key in keys {
                if !resolutions.iter().any(|known| known == key) {
                    resolutions.push(key.to_owned());
                }
            }
        }
        Self { types, resolutions }
    }

    /// Keep the organisation's order and names; drop what the queue lacks.
    fn narrow(&self, kind: Dictionary, entries: &mut Vec<DictEntry>) {
        let allowed = match kind {
            Dictionary::Types => &self.types,
            Dictionary::Resolutions => &self.resolutions,
            Dictionary::Priorities | Dictionary::Statuses => return,
        };
        entries.retain(|entry| allowed.contains(&entry.key));
    }
}
