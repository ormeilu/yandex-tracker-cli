//! Pages: reading, finding, and the writes that change a page.

use super::{content, done, failed, finish, gated, named, page_size};
use crate::api::wiki::LAST_SEARCH_PAGE;
use crate::cli::{Session, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, wiki as render};
use std::io::{IsTerminal as _, Write as _};

/// Show one page.
pub(super) async fn get(page: &str, source: bool, session: &Session) -> ExitCode {
    if source && std::io::stdout().is_terminal() {
        return report(
            &"--source contains unfenced Wiki markup; redirect it to a file or pipe",
            ExitCode::ConfirmationRequired,
        );
    }
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client.wiki_page(&slug).await {
        Ok(found) if source => match found.content {
            // The caller asked for the original bytes, not terminal rendering.
            Some(content) => match std::io::stdout().lock().write_all(content.as_bytes()) {
                Ok(()) => ExitCode::Success,
                Err(error) => report(&error, ExitCode::Failure),
            },
            None => report(
                &format!("wiki page `{slug}` has no source markup"),
                ExitCode::NotFound,
            ),
        },
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::page(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// The pages under one, a page of them at a time.
pub(super) async fn list(page: &str, cursor: Option<&str>, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client
        .wiki_descendants(&slug, cursor, page_size(session))
        .await
    {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::pages(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Search pages and files.
pub(super) async fn find(text: &str, kind: Option<&str>, page: u32, session: &Session) -> ExitCode {
    if !(1..=LAST_SEARCH_PAGE).contains(&page) {
        return report(
            &format!("--page runs from 1 to {LAST_SEARCH_PAGE}: the Wiki's search stops there"),
            ExitCode::ConfirmationRequired,
        );
    }
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    // The profile's list length, within the 1..50 search accepts.
    let limit = u32::try_from(session.display().limit.clamp(1, 50)).unwrap_or(50);

    match client.wiki_search(text, kind, page, limit).await {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::hits(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// What a page holds.
pub(super) async fn resources(
    page: &str,
    kind: Option<&str>,
    query: Option<&str>,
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
        .wiki_resources(&slug, kind, query, cursor, page_size(session))
        .await
    {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::resources(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Create a page.
pub(super) async fn create(
    page: &str,
    title: &str,
    from: Option<&str>,
    silent: bool,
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
    let mut body = serde_json::json!({ "slug": slug, "title": title });
    if let Some(from) = from {
        match content(from) {
            Ok(text) => body["content"] = serde_json::Value::String(text),
            Err(code) => return code,
        }
    }
    if let Some(code) = gated(&format!("create wiki page `{slug}`"), &body, false, session) {
        return code;
    }

    match client.wiki_create(&body, silent).await {
        Ok(made) => done(
            session,
            format!("created {} (id {})\n", made.slug, made.id),
            &serde_json::json!({ "action": "created", "slug": made.slug, "id": made.id }),
        ),
        Err(error) => failed(&error),
    }
}

/// Replace a page's text, retitle it, or both.
pub(super) async fn update(
    page: &str,
    title: Option<&str>,
    from: Option<&str>,
    merge: bool,
    silent: bool,
    session: &Session,
) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    if title.is_none() && from.is_none() {
        return report(
            &"nothing to change: pass --title, --from, or both",
            ExitCode::ConfirmationRequired,
        );
    }
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let mut body = serde_json::json!({});
    if let Some(title) = title {
        body["title"] = serde_json::Value::String(title.to_owned());
    }
    if let Some(from) = from {
        match content(from) {
            Ok(text) => body["content"] = serde_json::Value::String(text),
            Err(code) => return code,
        }
    }
    if let Some(code) = gated(&format!("update wiki page `{slug}`"), &body, false, session) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    match client.wiki_update(id, &body, merge, silent).await {
        Ok(page) => done(
            session,
            format!("updated {} (id {})\n", page.slug, page.id),
            &serde_json::json!({ "action": "updated", "slug": page.slug, "id": page.id }),
        ),
        Err(error) => failed(&error),
    }
}

/// Where appended text goes, as the Wiki names it.
pub(super) fn place(top: bool, anchor: Option<&str>) -> serde_json::Value {
    match anchor {
        Some(anchor) => serde_json::json!({ "anchor": { "name": anchor } }),
        None => serde_json::json!({
            "body": { "location": if top { "top" } else { "bottom" } }
        }),
    }
}

/// Add text to a page.
pub(super) async fn append(
    page: &str,
    from: &str,
    place: serde_json::Value,
    silent: bool,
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
    let text = match content(from) {
        Ok(text) => text,
        Err(code) => return code,
    };
    if text.is_empty() {
        return report(
            &"nothing to append: the text is empty",
            ExitCode::ConfirmationRequired,
        );
    }
    let mut body = place;
    body["content"] = serde_json::Value::String(text);
    if let Some(code) = gated(
        &format!("append to wiki page `{slug}`"),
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
    match client.wiki_append(id, &body, silent).await {
        Ok(page) => done(
            session,
            format!("appended to {} (id {})\n", page.slug, page.id),
            &serde_json::json!({ "action": "appended", "slug": page.slug, "id": page.id }),
        ),
        Err(error) => failed(&error),
    }
}

/// Delete a page, and print the only thing that can bring it back.
///
/// The recovery token is shown once, by this command, and by nothing else
/// ever again; so it goes to stdout with the exact command that uses it.
/// Taking the subpages too is a different size of mistake, and needs `--yes`.
pub(super) async fn delete(page: &str, recursive: bool, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let body = serde_json::json!({ "recursive": recursive });
    let action = if recursive {
        format!("delete wiki page `{slug}` and every page under it")
    } else {
        format!("delete wiki page `{slug}`")
    };
    if let Some(code) = gated(&action, &body, recursive, session) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    match client.wiki_delete(id, recursive).await {
        Ok(token) => done(
            session,
            format!(
                "deleted {slug} (id {id})\n\
                     recovery token {token} — shown only now; to restore:\n  \
                     ytcli wiki restore {token}\n"
            ),
            &serde_json::json!({
                "action": "deleted", "slug": slug, "id": id, "recovery_token": token
            }),
        ),
        Err(error) => failed(&error),
    }
}

/// Bring a deleted page back.
pub(super) async fn restore(token: &str, session: &Session) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let body = serde_json::json!({});
    if let Some(code) = gated(
        &format!("restore the wiki page deleted under token {token}"),
        &body,
        false,
        session,
    ) {
        return code;
    }

    match client.wiki_restore(token.trim()).await {
        Ok(restored) => {
            let pages = restored
                .pages_count
                .map_or_else(String::new, |count| format!(", {count} pages"));
            done(
                session,
                format!("restored {} (id {}{pages})\n", restored.slug, restored.id),
                &serde_json::json!({
                    "action": "restored", "slug": restored.slug, "id": restored.id,
                    "pages": restored.pages_count
                }),
            )
        }
        Err(error) => failed(&error),
    }
}
