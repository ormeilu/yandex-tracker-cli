//! Cloning a page or a grid, and following the operation it starts.

use super::{done, failed, finish, gated, named};
use crate::cli::{Session, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, wiki as render};

/// How long a clone is waited for before the command hands back its id.
const CLONE_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// The refusals the Wiki documents for a clone, in words a caller can act on.
const CLONE_REFUSALS: [(&str, &str); 6] = [
    (
        "IS_CLOUD_PAGE",
        "the page is a cloud page, which the Wiki cannot clone",
    ),
    ("SLUG_OCCUPIED", "a page already exists at the target"),
    ("SLUG_RESERVED", "the target address is reserved"),
    (
        "FORBIDDEN",
        "this account may not create a page at the target",
    ),
    ("QUOTA_EXCEEDED", "the organisation's Wiki quota is used up"),
    (
        "CLUSTER_BLOCKED",
        "the Wiki is not taking writes here right now",
    ),
];

/// A refused clone, told by its `error_code` when the Wiki gave one.
pub(super) fn clone_refused(error: &crate::api::error::ApiError) -> ExitCode {
    if let crate::api::error::ApiError::WikiRejected { message, .. } = error
        && let Some((code, meaning)) = CLONE_REFUSALS
            .iter()
            .find(|(code, _)| message.contains(code))
    {
        return report(
            &format!("the Wiki would not clone it: {meaning} ({code})"),
            ExitCode::ApiRejected,
        );
    }
    failed(error)
}

/// Copy a page.
pub(super) async fn clone_page(
    page: &str,
    target: &str,
    mut body: serde_json::Value,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let target = match named(target) {
        Ok(target) => target,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    body["target"] = serde_json::Value::String(target.clone());
    if let Some(code) = gated(
        &format!("clone wiki page `{slug}` to `{target}`"),
        &body,
        false,
        session,
    ) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    let operation = match client.wiki_clone_page(id, &body).await {
        Ok(operation) => operation,
        Err(error) => return clone_refused(&error),
    };
    followed(&client, &operation, no_wait, session, |done| {
        format!("cloned {slug} to {}\n", done.page_slug().unwrap_or(&target))
    })
    .await
}

/// Copy a grid onto a page.
pub(super) async fn clone_grid(
    grid: &str,
    target: &str,
    mut body: serde_json::Value,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    let target = match named(target) {
        Ok(target) => target,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    body["target"] = serde_json::Value::String(target.clone());
    if let Some(code) = gated(
        &format!("clone wiki grid `{grid}` onto `{target}`"),
        &body,
        false,
        session,
    ) {
        return code;
    }

    let operation = match client.wiki_clone_grid(grid.trim(), &body).await {
        Ok(operation) => operation,
        Err(error) => return clone_refused(&error),
    };
    followed(&client, &operation, no_wait, session, |done| {
        format!(
            "cloned grid {grid} to {}: grid {}\n",
            done.page_slug().unwrap_or(&target),
            done.grid_id().as_deref().unwrap_or("-")
        )
    })
    .await
}

/// Wait for an operation to end and say what it made — or, with `--no-wait`
/// or past the deadline, hand back the command that asks again.
///
/// Progress goes to stderr, and only to a terminal; stdout carries the one
/// line of result.
pub(super) async fn followed(
    client: &crate::api::Client,
    operation: &crate::api::wiki::WikiOperation,
    no_wait: bool,
    session: &Session,
    describe: impl FnOnce(&crate::api::wiki::OperationStatus) -> String,
) -> ExitCode {
    let ask_again = format!("ytcli wiki operation {} {}", operation.kind, operation.id);
    if no_wait {
        return done(
            session,
            format!(
                "started operation {} {}; follow it with `{ask_again}`\n",
                operation.kind, operation.id
            ),
            &serde_json::json!({
                "action": "started", "operation": { "type": operation.kind, "id": operation.id }
            }),
        );
    }

    let walk = crate::render::progress::Walk::start("cloning");
    let deadline = std::time::Instant::now() + CLONE_WAIT;
    let status = loop {
        let status = match client.wiki_operation(operation).await {
            Ok(status) => status,
            Err(error) => {
                walk.finish();
                return failed(&error);
            }
        };
        if status.is_done() {
            break status;
        }
        walk.say(&status.percentage.map_or_else(
            || format!("cloning: {}", status.status),
            |percentage| format!("cloning: {percentage:.0}%"),
        ));
        if std::time::Instant::now() >= deadline {
            walk.finish();
            return report(
                &format!("the Wiki is still working on it; ask again with `{ask_again}`"),
                ExitCode::Failure,
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    };
    walk.finish();

    if status.status == "failed" {
        return report(
            &format!(
                "the clone failed: {}",
                status
                    .details
                    .as_deref()
                    .unwrap_or("the Wiki gave no reason")
            ),
            ExitCode::ApiRejected,
        );
    }
    done(
        session,
        describe(&status),
        &serde_json::to_value(&status).unwrap_or_default(),
    )
}

/// Where an operation has got to.
pub(super) async fn show_operation(
    operation: &crate::api::wiki::WikiOperation,
    session: &Session,
) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client.wiki_operation(operation).await {
        Ok(status) => finish(match session.render.format {
            Format::Text => Ok(render::operation(operation, &status)),
            Format::JsonRaw => machine(&status, Format::Json),
            other => machine(&status, other),
        }),
        Err(error) => failed(&error),
    }
}
