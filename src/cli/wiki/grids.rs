//! Grids: reading them and every write that changes one.

use super::{content, counted, done, failed, finish, gated, named, page_size};
use crate::api::wiki::GridQuery;
use crate::cli::{Session, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, wiki as render};

/// The grids on a page.
pub(super) async fn grids(page: &str, cursor: Option<&str>, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client.wiki_grids(&slug, cursor, page_size(session)).await {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::grids(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// One grid.
pub(super) async fn grid(id: &str, query: GridQuery<'_>, session: &Session) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client.wiki_grid(id.trim(), query).await {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::grid(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// One change to a grid, made against the revision it was read at.
///
/// The Wiki refuses a write whose revision is no longer the grid's, which is
/// the whole protection against overwriting somebody's edit made in between.
/// So every change carries one: the caller's, when they read the grid
/// themselves and say so with `--revision`; otherwise the grid's current one,
/// read just before. The read comes after the gate, so a dry run sends
/// nothing and says where the revision will come from.
struct GridChange<'a> {
    grid: &'a str,
    action: String,
    done: String,
    method: reqwest::Method,
    tail: &'static str,
    body: serde_json::Value,
    confirm: bool,
    revision: Option<&'a str>,
}

async fn change_grid(change: GridChange<'_>, session: &Session) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let grid = change.grid.trim();
    let mut body = change.body;
    body["revision"] = serde_json::Value::String(
        change
            .revision
            .map_or_else(|| "<current, read first>".to_owned(), str::to_owned),
    );
    if let Some(code) = gated(&change.action, &body, change.confirm, session) {
        return code;
    }

    if change.revision.is_none() {
        match client.wiki_grid(grid, GridQuery::default()).await {
            Ok(current) => body["revision"] = serde_json::Value::String(current.revision),
            Err(error) => return failed(&error),
        }
    }
    match client
        .wiki_grid_write(change.method, grid, change.tail, Some(&body))
        .await
    {
        Ok(answer) => done(
            session,
            changed(&change.done, &answer),
            &serde_json::json!({ "action": change.done, "grid": grid, "result": answer }),
        ),
        Err(error) => failed(&error),
    }
}

/// What a grid write did, the rows it made, and the revision it left.
pub(super) fn changed(done: &str, answer: &serde_json::Value) -> String {
    let text = |value: Option<&serde_json::Value>| match value {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(serde_json::Value::Null) | None => None,
        Some(other) => Some(other.to_string()),
    };
    let made: Vec<String> = answer
        .get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| text(row.get("id")))
        .collect();
    let made = if made.is_empty() {
        String::new()
    } else {
        format!(" (rows {})", made.join(", "))
    };
    let revision = text(answer.get("revision")).unwrap_or_else(|| "-".to_owned());
    format!("{done}{made}; revision {revision}\n")
}

/// JSON from a file or stdin that has to be a non-empty array.
pub(super) fn json_list(from: &str, what: &str) -> Result<Vec<serde_json::Value>, ExitCode> {
    let text = content(from)?;
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(serde_json::Value::Array(items)) if !items.is_empty() => Ok(items),
        Ok(_) => Err(report(
            &format!("{from} holds no {what}: expected a JSON array with at least one"),
            ExitCode::ConfirmationRequired,
        )),
        Err(error) => Err(report(
            &format!("{from} is not JSON: {error}"),
            ExitCode::ConfirmationRequired,
        )),
    }
}

pub(super) async fn grid_create(page: &str, title: &str, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let body = serde_json::json!({ "page": { "slug": slug }, "title": title });
    if let Some(code) = gated(
        &format!("create a grid on wiki page `{slug}`"),
        &body,
        false,
        session,
    ) {
        return code;
    }

    match client.wiki_grid_create(&body).await {
        Ok(grid) => done(
            session,
            format!(
                "created grid {} on {slug}; revision {}\n",
                grid.id, grid.revision
            ),
            &serde_json::json!({
                "action": "created grid", "slug": slug, "grid": grid.id,
                "revision": grid.revision
            }),
        ),
        Err(error) => failed(&error),
    }
}

pub(super) async fn grid_update(
    grid: &str,
    title: Option<&str>,
    sort: Option<&str>,
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let mut body = serde_json::json!({});
    if let Some(title) = title {
        body["title"] = serde_json::Value::String(title.to_owned());
    }
    if let Some(sort) = sort {
        let mut order = serde_json::Map::new();
        for part in sort
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            match part.split_once(':') {
                Some((slug, direction @ ("asc" | "desc"))) if !slug.is_empty() => {
                    order.insert(
                        slug.to_owned(),
                        serde_json::Value::String(direction.to_owned()),
                    );
                }
                _ => {
                    return report(
                        &format!(
                            "--sort takes slug:asc or slug:desc, comma-separated; got `{part}`"
                        ),
                        ExitCode::ConfirmationRequired,
                    );
                }
            }
        }
        body["default_sort"] = serde_json::Value::Object(order);
    }
    if title.is_none() && sort.is_none() {
        return report(
            &"nothing to change: pass --title, --sort, or both",
            ExitCode::ConfirmationRequired,
        );
    }
    let change = GridChange {
        grid,
        action: format!("change wiki grid `{grid}`"),
        done: format!("changed grid {grid}"),
        method: reqwest::Method::POST,
        tail: "",
        body,
        confirm: false,
        revision,
    };
    change_grid(change, session).await
}

/// Delete a grid. The Wiki keeps nothing to restore it from.
pub(super) async fn grid_delete(grid: &str, session: &Session) -> ExitCode {
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let grid = grid.trim();
    let body = serde_json::json!({ "grid": grid });
    if let Some(code) = gated(&format!("delete wiki grid `{grid}`"), &body, true, session) {
        return code;
    }

    match client
        .wiki_grid_write(reqwest::Method::DELETE, grid, "", None)
        .await
    {
        Ok(_) => done(
            session,
            format!("deleted grid {grid}\n"),
            &serde_json::json!({ "action": "deleted grid", "grid": grid }),
        ),
        Err(error) => failed(&error),
    }
}

pub(super) async fn rows_add(
    grid: &str,
    from: &str,
    mut body: serde_json::Value,
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let rows = match json_list(from, "rows") {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let count = counted(rows.len(), "row");
    body["rows"] = serde_json::Value::Array(rows);
    let change = GridChange {
        grid,
        action: format!("add {count} to wiki grid `{grid}`"),
        done: format!("added {count} to grid {grid}"),
        method: reqwest::Method::POST,
        tail: "/rows",
        body,
        confirm: false,
        revision,
    };
    change_grid(change, session).await
}

pub(super) async fn columns_add(
    grid: &str,
    from: &str,
    position: Option<u64>,
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let columns = match json_list(from, "columns") {
        Ok(columns) => columns,
        Err(code) => return code,
    };
    let count = counted(columns.len(), "column");
    let mut body = serde_json::json!({ "columns": columns });
    if let Some(position) = position {
        body["position"] = serde_json::json!(position);
    }
    let change = GridChange {
        grid,
        action: format!("add {count} to wiki grid `{grid}`"),
        done: format!("added {count} to grid {grid}"),
        method: reqwest::Method::POST,
        tail: "/columns",
        body,
        confirm: false,
        revision,
    };
    change_grid(change, session).await
}

/// Set cells from `ROW:SLUG=VALUE` pairs.
///
/// The value is read the way `issue update --set` reads one: JSON when it
/// parses as JSON, text otherwise, and `ROW:SLUG:=json` to say which.
pub(super) async fn cells_set(
    grid: &str,
    set: &[String],
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let mut cells = Vec::with_capacity(set.len());
    for raw in set {
        let parsed = raw.split_once(':').and_then(|(row, rest)| {
            let row: u64 = row.trim().parse().ok()?;
            Some((row, crate::cli::write::parse_assignment(rest)))
        });
        match parsed {
            // The Wiki takes the row as a number here, and a string everywhere else.
            Some((row, Ok((slug, value)))) => cells.push(serde_json::json!({
                "row_id": row, "column_slug": slug, "value": value
            })),
            Some((_, Err(problem))) => {
                return report(&problem, ExitCode::ConfirmationRequired);
            }
            None => {
                return report(
                    &format!("--set takes ROW:SLUG=VALUE, the row a number; got `{raw}`"),
                    ExitCode::ConfirmationRequired,
                );
            }
        }
    }
    let count = counted(cells.len(), "cell");
    let change = GridChange {
        grid,
        action: format!("set {count} in wiki grid `{grid}`"),
        done: format!("set {count} in grid {grid}"),
        method: reqwest::Method::POST,
        tail: "/cells",
        body: serde_json::json!({ "cells": cells }),
        confirm: false,
        revision,
    };
    change_grid(change, session).await
}

/// Where `wiki rows-move` puts a row.
pub(super) struct RowMove<'a> {
    pub(super) after: Option<&'a str>,
    pub(super) position: Option<u64>,
    pub(super) count: Option<u64>,
}

pub(super) async fn rows_delete(
    grid: &str,
    rows: &[String],
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let change = GridChange {
        grid,
        action: format!(
            "delete {} from wiki grid `{grid}`",
            counted(rows.len(), "row")
        ),
        done: format!("deleted {} from grid {grid}", counted(rows.len(), "row")),
        method: reqwest::Method::DELETE,
        tail: "/rows",
        body: serde_json::json!({ "row_ids": rows }),
        confirm: true,
        revision,
    };
    change_grid(change, session).await
}

pub(super) async fn rows_move(
    grid: &str,
    row: &str,
    to: RowMove<'_>,
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let mut body = serde_json::json!({ "row_id": row });
    if let Some(after) = to.after {
        body["after_row_id"] = serde_json::Value::String(after.to_owned());
    }
    if let Some(position) = to.position {
        body["position"] = serde_json::json!(position);
    }
    if let Some(count) = to.count {
        body["rows_count"] = serde_json::json!(count);
    }
    let change = GridChange {
        grid,
        action: format!("move row {row} in wiki grid `{grid}`"),
        done: format!("moved row {row} in grid {grid}"),
        method: reqwest::Method::POST,
        tail: "/rows/move",
        body,
        confirm: false,
        revision,
    };
    change_grid(change, session).await
}

pub(super) async fn columns_delete(
    grid: &str,
    columns: &[String],
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let change = GridChange {
        grid,
        action: format!(
            "delete {} from wiki grid `{grid}`",
            counted(columns.len(), "column")
        ),
        done: format!(
            "deleted {} from grid {grid}",
            counted(columns.len(), "column")
        ),
        method: reqwest::Method::DELETE,
        tail: "/columns",
        body: serde_json::json!({ "column_slugs": columns }),
        confirm: true,
        revision,
    };
    change_grid(change, session).await
}

pub(super) async fn columns_move(
    grid: &str,
    column: &str,
    position: u64,
    count: Option<u64>,
    revision: Option<&str>,
    session: &Session,
) -> ExitCode {
    let mut body = serde_json::json!({ "column_slug": column, "position": position });
    if let Some(count) = count {
        body["columns_count"] = serde_json::json!(count);
    }
    let change = GridChange {
        grid,
        action: format!("move column {column} in wiki grid `{grid}`"),
        done: format!("moved column {column} in grid {grid}"),
        method: reqwest::Method::POST,
        tail: "/columns/move",
        body,
        confirm: false,
        revision,
    };
    change_grid(change, session).await
}
