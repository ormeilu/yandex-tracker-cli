//! Writing comments: add, edit, delete, with the body from an argument, a
//! file or stdin.

use crate::cli::work::issue::{
    CommentCommand, CommentGroup, body_text, delete_with_gate, read_from,
};
use crate::cli::write::{Gate, Intent, check};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;

pub(super) async fn comment_group(group: &CommentGroup, session: &Session) -> ExitCode {
    let (text, from) = (group.text.as_deref(), group.from.as_deref());
    match (&group.command, group.key.as_deref()) {
        (Some(command), _) => comment_write(command, session).await,
        (None, Some(key)) if text.is_some() || from.is_some() => {
            comment(key, text, from, session).await
        }
        // clap cannot require two positionals that a subcommand replaces,
        // so the bare form is checked here rather than in the parser.
        (None, _) => report(
            &"usage: ytcli issue comment <KEY> <TEXT>, or <KEY> --from <PATH>; \
              see `issue comment --help`",
            ExitCode::ConfirmationRequired,
        ),
    }
}

/// Adding, rewriting and removing comments.
async fn comment_write(command: &CommentCommand, session: &Session) -> ExitCode {
    match command {
        CommentCommand::Add { key, text, from } => {
            comment(key, text.as_deref(), from.as_deref(), session).await
        }
        CommentCommand::Edit {
            key,
            id,
            text,
            from,
        } => {
            let (client, key) = match session.client_for(key).await {
                Ok(pair) => pair,
                Err(code) => return code,
            };

            let text_body = match text_from(text.as_deref(), from.as_deref()) {
                Ok(text) => text,
                Err(code) => return code,
            };

            let body = serde_json::json!({ "text": text_body });
            let targets = [key.clone()];
            let intent = Intent {
                action: &format!("replace the text of comment {id} on {key}"),
                targets: &targets,
                body: &body,
                always_confirm: false,
            };
            if let Gate::Stop(code) = check(&intent, session) {
                return code;
            }

            match client.update_comment(&key, id, &text_body).await {
                Ok(comment) => {
                    emit(&format!("{key} comment {} edited\n", comment.id));
                    ExitCode::Success
                }
                Err(error) => {
                    let code = error.exit_code();
                    report(&error, code)
                }
            }
        }
        CommentCommand::Delete { key, id } => {
            delete_with_gate(key, id, session, "comment", |client, key, id| {
                Box::pin(async move { client.delete_comment(key, id).await })
            })
            .await
        }
    }
}

/// A comment body, from the argument or from `--from`.
///
/// The Wiki commands already took long text with `--from`, and the same habit
/// failing on a comment cost a round trip to learn a second spelling.
fn text_from(text: Option<&str>, from: Option<&str>) -> Result<String, ExitCode> {
    match (text, from) {
        (_, Some(path)) => read_from(path),
        (Some(text), None) => body_text(text),
        (None, None) => Err(report(
            &"no comment text: pass it as an argument, or --from <PATH>",
            ExitCode::ConfirmationRequired,
        )),
    }
}

pub(super) async fn comment(
    target: &str,
    text: Option<&str>,
    from: Option<&str>,
    session: &Session,
) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let key = key.as_str();

    let text_body = match text_from(text, from) {
        Ok(text) => text,
        Err(code) => return code,
    };

    let body = serde_json::json!({ "text": text_body });
    let targets = [key.to_owned()];
    let intent = Intent {
        action: &format!("comment on {key}"),
        targets: &targets,
        body: &body,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    match client.add_comment(key, &text_body).await {
        Ok(comment) => {
            emit(&format!("{key} comment {}\n", comment.id));
            ExitCode::Success
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}
