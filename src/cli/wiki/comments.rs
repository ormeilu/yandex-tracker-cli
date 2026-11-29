//! Comments on a page.

use super::{done, failed, finish, gated, named, page_size};
use crate::api::wiki::CommentScope;
use crate::cli::{Session, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, wiki as render};

/// A page's comments, or one thread of them.
pub(super) async fn comments(
    page: &str,
    scope: CommentScope<'_>,
    cursor: Option<&str>,
    session: &Session,
) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client
        .wiki_comments(&slug, scope, cursor, page_size(session))
        .await
    {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::comments(&slug, &found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Comment on a page, or reply to one of its comments.
///
/// Like `issue comment`, the text is the argument, or `--from` a file or
/// stdin: a comment is short more often than a page is.
pub(super) async fn comment(
    page: &str,
    said: &str,
    reply_to: Option<u64>,
    quote: Option<&str>,
    session: &Session,
) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    if said.trim().is_empty() {
        return report(
            &"nothing to say: the comment is empty",
            ExitCode::ConfirmationRequired,
        );
    }
    let mut body = serde_json::json!({ "body": said });
    if let Some(parent) = reply_to {
        body["parent_id"] = serde_json::json!(parent);
    }
    if let Some(quote) = quote {
        body["inline_text"] = serde_json::Value::String(quote.to_owned());
    }
    let action = match reply_to {
        Some(parent) => format!("reply to comment {parent} on wiki page `{slug}`"),
        None => format!("comment on wiki page `{slug}`"),
    };
    if let Some(code) = gated(&action, &body, false, session) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    match client.wiki_comment(id, &body).await {
        Ok(made) => done(
            session,
            format!("commented on {slug}: comment {}\n", made.id),
            &serde_json::json!({ "action": "commented", "slug": slug, "comment": made.id }),
        ),
        Err(error) => failed(&error),
    }
}

/// Delete a comment. The Wiki keeps nothing to restore it from.
pub(super) async fn delete_comment(page: &str, comment: u64, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let body = serde_json::json!({ "comment": comment });
    if let Some(code) = gated(
        &format!("delete comment {comment} on wiki page `{slug}`"),
        &body,
        true,
        session,
    ) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    match client.wiki_delete_comment(id, comment).await {
        Ok(left) => {
            let left = left.map_or_else(String::new, |count| format!("; {count} left"));
            done(
                session,
                format!("deleted comment {comment} on {slug}{left}\n"),
                &serde_json::json!({ "action": "deleted comment", "slug": slug, "comment": comment }),
            )
        }
        Err(error) => failed(&error),
    }
}
