//! Searching: `issue find` and `issue count`, from flags or from YQL.

use crate::api::query::Filter;
use crate::cli::work::issue::{FindArgs, FindCommand};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, text};

/// Turn the search flags into a query, falling back to the profile's queue.
///
/// A search with nothing to narrow it would ask Tracker for every issue in the
/// organisation, so the pinned queue steps in — that is what pinning is for.
fn query_for(args: &FindArgs, session: &Session) -> Result<String, ExitCode> {
    if let Some(yql) = &args.yql {
        return Ok(yql.clone());
    }
    if args.text.iter().any(|term| term.trim().is_empty()) {
        return Err(report(
            &"--text cannot be empty",
            ExitCode::ConfirmationRequired,
        ));
    }

    let mut filter = Filter {
        queue: args.queue.clone(),
        assignee: args.assignee.clone(),
        status: args.status.clone(),
        tags: args.tags.clone(),
        parent: args.parent.clone(),
        epic: args.epic.clone(),
        issue_type: args.issue_type.clone(),
        text: args.text.clone(),
    };

    if filter.queue.is_none() && filter.parent.is_none() && filter.epic.is_none() {
        filter.queue = session.default_queue().map(ToOwned::to_owned);
    }

    if filter.is_empty() {
        return Err(report(
            &"no filter given: pass --queue, --assignee, --status, --tags, --parent, --epic, --type, --text or --yql, \
              or pin a queue in .tracker.toml",
            ExitCode::ConfirmationRequired,
        ));
    }

    Ok(filter.to_query())
}

pub(super) async fn find(command: &FindCommand, session: &Session) -> ExitCode {
    let args = &command.filter;
    let fields = match row_fields(&command.fields) {
        Ok(fields) => fields,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let query = match query_for(args, session) {
        Ok(query) => query,
        Err(code) => return code,
    };

    let display = session.display();
    let per_page = args.limit.unwrap_or(display.limit);
    let Ok(per_page) = u32::try_from(per_page.max(1)) else {
        return report(&"--limit is too large", ExitCode::ConfirmationRequired);
    };

    if args.all {
        return find_all(&client, &query, per_page, args, fields.as_deref(), session).await;
    }

    match client.search(&query, args.page.max(1), per_page).await {
        Ok(page) => emit_page(&page, fields.as_deref(), session),
        Err(error) => search_failed(&error, args),
    }
}

/// What `--fields` asks each row of a search to show.
///
/// `None` is the usual table. The key starts every row anyway, so asking for
/// it again is dropped rather than printed twice; `links` is refused, because a
/// search answers without them and a row of `links=none` would be a lie.
fn row_fields(requested: &[String]) -> Result<Option<Vec<String>>, ExitCode> {
    if requested.is_empty() {
        return Ok(None);
    }
    if requested.iter().any(|field| field == "links") {
        return Err(report(
            &"search results carry no links: use `ytcli issue get <KEY> --fields links`",
            ExitCode::ConfirmationRequired,
        ));
    }
    Ok(Some(
        requested
            .iter()
            .filter(|field| field.as_str() != "key")
            .cloned()
            .collect(),
    ))
}

/// Report a refused search, pointing at the flag that does what the filter
/// could not.
///
/// Tracker calls the filter `"Parent Issue"`, and `Parent:` is a bare 422 that
/// names a filter which does not exist. `--parent` already knows the right
/// name, so the refusal says to use it.
fn search_failed(error: &crate::api::error::ApiError, args: &FindArgs) -> ExitCode {
    let code = error.exit_code();
    let Some(yql) = args.yql.as_deref() else {
        return report(error, code);
    };
    let crate::api::error::ApiError::Rejected { message, .. } = error else {
        return report(error, code);
    };
    let lowered = yql.to_ascii_lowercase();
    if !message.to_lowercase().contains("parent") || lowered.contains("parent issue") {
        return report(error, code);
    }

    // `to_ascii_lowercase` keeps byte offsets, so the position found in the
    // lowered text indexes the original.
    let key = lowered.find("parent:").and_then(|at| {
        let rest = yql.get(at + "parent:".len()..)?.trim_start();
        let token: String = rest
            .trim_start_matches('"')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        token.contains('-').then_some(token)
    });
    let hint = key.map_or_else(
        || "use `ytcli issue find --parent <KEY>` for sub-issues".to_owned(),
        |key| format!("use `ytcli issue find --parent {key}` for its sub-issues"),
    );
    report(
        &format!("{error} — Tracker has no Parent filter; {hint}"),
        code,
    )
}

/// Walk every page up to the ceiling.
///
/// Refusing past `--max` rather than truncating is the whole point: a silently
/// short answer reads exactly like a complete one.
async fn find_all(
    client: &crate::api::Client,
    query: &str,
    per_page: u32,
    args: &FindArgs,
    fields: Option<&[String]>,
    session: &Session,
) -> ExitCode {
    let max = args.max.unwrap_or(session.display().max);
    let mut collected: Vec<crate::api::models::Issue> = Vec::new();
    let mut page_number = 1;
    let mut total = None;
    let walk = crate::render::progress::Walk::start("searching");

    loop {
        let page = match client.search(query, page_number, per_page).await {
            Ok(page) => page,
            Err(error) => {
                walk.finish();
                return search_failed(&error, args);
            }
        };
        total = page.total.or(total);

        if collected.len() + page.items.len() > max {
            walk.finish();
            return report(
                &format!(
                    "more than --max {max} issues match ({}); narrow the filter or raise --max",
                    total.map_or_else(|| "unknown total".to_owned(), |t| t.to_string()),
                ),
                ExitCode::ConfirmationRequired,
            );
        }

        let more = page.has_more();
        collected.extend(page.items);
        walk.page(page_number, collected.len(), total);
        if !more {
            break;
        }
        page_number += 1;
    }
    walk.finish();

    let Ok(count) = u32::try_from(collected.len()) else {
        return report(&"too many results to render", ExitCode::Failure);
    };
    let page = crate::api::models::Page {
        items: collected,
        page: 1,
        per_page: count.max(1),
        total: total.or(Some(u64::from(count))),
    };
    emit_page(&page, fields, session)
}

fn emit_page(
    page: &crate::api::models::Page<crate::api::models::Issue>,
    fields: Option<&[String]>,
    session: &Session,
) -> ExitCode {
    let rendered = match (session.render.format, fields) {
        (Format::Text, Some(fields)) => {
            Ok(text::issue_page_selected(page, fields, &session.render))
        }
        (Format::Text, None) => Ok(text::issue_page(page, &session.render)),
        // The upstream payload for a search is an array of issues; raw and
        // normalised differ only in field names, so raw maps onto our schema.
        (Format::JsonRaw, _) => machine(&page.items, Format::Json),
        (other, _) => machine(&page.items, other),
    };

    match rendered {
        Ok(text) => {
            emit(&text);
            ExitCode::Success
        }
        Err(error) => report(&error, ExitCode::Failure),
    }
}

/// The cheapest question in the tool: one number, no issue bodies.
pub(super) async fn count(args: &FindArgs, session: &Session) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let query = match query_for(args, session) {
        Ok(query) => query,
        Err(code) => return code,
    };

    match client.count(&query).await {
        Ok(count) => {
            emit(&format!("{count}\n"));
            ExitCode::Success
        }
        Err(error) => search_failed(&error, args),
    }
}
