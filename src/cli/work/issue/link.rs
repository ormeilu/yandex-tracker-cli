//! Writing links between issues.

use crate::api::models::LinkKind;
use crate::cli::work::issue::{LinkCommand, delete_with_gate};
use crate::cli::write::{Gate, Intent, check};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;

/// The four link *type* ids that are not link *relationships*.
///
/// `GET /v3/linktypes` answers with `depends`, `subtask`, `epic` and the rest;
/// a write takes a directional phrase — `depends on`, `is subtask for` — and
/// Tracker refuses anything else with `Unrecognized value`. The two lists were
/// confused in this tool's own help until a live check caught it, which is
/// evidence enough that the confusion is easy.
///
/// Only these four are refused here. Tracker tolerates hyphens for the rest,
/// and `cloners` is a real type in an organisation checked against, so a closed
/// list of accepted values here would block a write that would have worked.
pub(super) fn corrected(relation: &str) -> Option<&'static str> {
    let normalised = relation
        .trim()
        .to_ascii_lowercase()
        .replace(['-', '_'], " ");
    Some(match normalised.as_str() {
        "depends" => "depends on",
        "parent" => "is parent task for",
        "subtask" => "is subtask for",
        "epic" => "is epic of",
        _ => return None,
    })
}

pub(super) async fn link_write(command: &LinkCommand, session: &Session) -> ExitCode {
    match command {
        LinkCommand::Add {
            key,
            relation,
            other,
        } => {
            // Four names look right and are not, and they are wrong in a way
            // Tracker's own refusal does not help with: it names the value it
            // did not recognise and never what it wanted instead.
            if let Some(correct) = corrected(relation) {
                return report(
                    &format!(
                        "`{relation}` is the id of a link type, not a relationship: write `{correct}`. \
                         Use `ytcli issue links KEY --relationships` to copy the correct direction, \
                         or see `ytcli link types`."
                    ),
                    ExitCode::ConfirmationRequired,
                );
            }

            let (client, key) = match session.client_for(key).await {
                Ok(pair) => pair,
                Err(code) => return code,
            };

            let relation = match relation.as_str() {
                "subtask-of" => "is subtask for",
                "parent-of" => "is parent task for",
                other => other,
            };
            let body = serde_json::json!({ "relationship": relation, "issue": other });
            let targets = [key.clone()];
            let intent = Intent {
                action: &format!("link {key} {relation} {other}"),
                targets: &targets,
                body: &body,
                always_confirm: false,
            };
            if let Gate::Stop(code) = check(&intent, session) {
                return code;
            }

            match client.add_link(&key, relation, other).await {
                Ok(()) => {
                    emit(&format!("{key} {relation} {other}\n"));
                    ExitCode::Success
                }
                Err(crate::api::error::ApiError::Rejected {
                    status:
                        reqwest::StatusCode::CONFLICT | reqwest::StatusCode::UNPROCESSABLE_ENTITY,
                    ..
                }) if client.issue_links(&key).await.is_ok_and(|links| {
                    links.iter().any(|link| {
                        link.key.eq_ignore_ascii_case(other)
                            && ((link.kind == LinkKind::Relates
                                && relation.eq_ignore_ascii_case("relates"))
                                || link
                                    .relation
                                    .as_deref()
                                    .is_some_and(|actual| actual.eq_ignore_ascii_case(relation)))
                    })
                }) =>
                {
                    emit(&format!("already linked: {key} {relation} {other}\n"));
                    ExitCode::Success
                }
                Err(error) => {
                    let code = error.exit_code();
                    report(&error, code)
                }
            }
        }
        LinkCommand::Delete { key, id } => {
            delete_with_gate(key, id, session, "link", |client, key, id| {
                Box::pin(async move { client.delete_link(key, id).await })
            })
            .await
        }
    }
}
