//! Writing the checklist: add, tick, untick, delete.

use crate::cli::work::issue::{CheckCommand, delete_with_gate};
use crate::cli::write::{Gate, Intent, Me, check};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::text;

pub(super) async fn check_write(command: &CheckCommand, session: &Session) -> ExitCode {
    match command {
        CheckCommand::Add {
            key,
            text: line,
            assignee,
            deadline,
        } => {
            let (client, key) = match session.client_for(key).await {
                Ok(pair) => pair,
                Err(code) => return code,
            };

            let mut body = serde_json::Map::new();
            body.insert("text".to_owned(), serde_json::json!(line));
            if let Some(assignee) = assignee {
                let queues = crate::state::cache::queue_of(&key)
                    .map(ToOwned::to_owned)
                    .into_iter()
                    .collect();
                let assignee = match Me::new(&client, queues).person(assignee).await {
                    Ok(assignee) => assignee,
                    Err(code) => return code,
                };
                body.insert("assignee".to_owned(), serde_json::json!(assignee));
            }
            if let Some(deadline) = deadline {
                body.insert(
                    "deadline".to_owned(),
                    serde_json::json!({ "date": deadline }),
                );
            }
            let body = serde_json::Value::Object(body);

            let targets = [key.clone()];
            let intent = Intent {
                action: &format!("add a checklist line to {key}"),
                targets: &targets,
                body: &body,
                always_confirm: false,
            };
            if let Gate::Stop(code) = check(&intent, session) {
                return code;
            }

            match client.add_checklist_item(&key, &body).await {
                Ok(items) => {
                    emit(&text::checklist(&key, &items, &session.render));
                    ExitCode::Success
                }
                Err(error) => {
                    let code = error.exit_code();
                    report(&error, code)
                }
            }
        }
        CheckCommand::Tick { key, id } => set_checked(key, id, true, session).await,
        CheckCommand::Untick { key, id } => set_checked(key, id, false, session).await,
        CheckCommand::Delete { key, id } => {
            delete_with_gate(key, id, session, "checklist item", |client, key, id| {
                Box::pin(async move { client.delete_checklist_item(key, id).await })
            })
            .await
        }
    }
}

async fn set_checked(target: &str, id: &str, checked: bool, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    let body = serde_json::json!({ "checked": checked });
    let targets = [key.clone()];
    let verb = if checked { "tick" } else { "untick" };
    let intent = Intent {
        action: &format!("{verb} checklist item {id} of {key}"),
        targets: &targets,
        body: &body,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    match client.update_checklist_item(&key, id, &body).await {
        Ok(items) => {
            emit(&text::checklist(&key, &items, &session.render));
            ExitCode::Success
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}
