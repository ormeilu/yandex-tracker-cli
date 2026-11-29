//! Reading one issue: the issue itself, with the pictures its description
//! points at, and its links, comments, changelog, worklog and checklist.

use crate::api::models::Issue;
use crate::cli::work::issue::finish;
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::body::image;
use crate::render::{Format, machine, text};

/// Read an issue's worklog.
pub(super) async fn worklogs(target: &str, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    match client.worklogs(&key).await {
        Ok(entries) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::worklogs(&key, &entries, &session.render)),
                other => machine(&entries, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Read an issue's checklist.
pub(super) async fn checklist(target: &str, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    match client.checklist(&key).await {
        Ok(items) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::checklist(&key, &items, &session.render)),
                other => machine(&items, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

pub(super) async fn get(targets: &[String], fields: &[String], session: &Session) -> ExitCode {
    if let [target] = targets {
        return get_one(target, fields, true, session).await;
    }

    let format = session.render.format;
    let mut exit = ExitCode::Success;
    let mut shown = 0;
    let mut rows = Vec::new();
    for target in targets {
        let code = if format == Format::Text {
            let code = get_one(target, fields, false, session).await;
            if code != ExitCode::Success {
                emit(&format!("{target}  -\n"));
            }
            code
        } else {
            match get_machine_row(target, format, session).await {
                Ok(row) => {
                    rows.push(row);
                    ExitCode::Success
                }
                Err(code) => {
                    rows.push(serde_json::Value::Null);
                    code
                }
            }
        };
        if code == ExitCode::Success {
            shown += 1;
        } else if exit == ExitCode::Success {
            exit = code;
        }
    }

    if format == Format::Text {
        emit(&format!("shown {shown} of {}\n", targets.len()));
    } else {
        match machine(&rows, format) {
            Ok(text) => emit(&text),
            Err(error) => return report(&error, ExitCode::Failure),
        }
    }
    exit
}

async fn get_machine_row(
    target: &str,
    format: Format,
    session: &Session,
) -> Result<serde_json::Value, ExitCode> {
    let (client, key) = session.client_for(target).await?;
    let (issue, raw) = fetch_issue(&client, &key, format != Format::JsonRaw).await?;
    if format == Format::JsonRaw {
        Ok(raw)
    } else {
        serde_json::to_value(issue).map_err(|error| report(&error, ExitCode::Failure))
    }
}

/// Fetch one issue and render it at whichever rung of the ladder was asked for.
async fn get_one(target: &str, fields: &[String], single: bool, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let key = key.as_str();

    let with_links = single || fields.is_empty() || fields.iter().any(|field| field == "links");
    let (issue, raw) = match fetch_issue(&client, key, with_links).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    // Pictures are fetched before the issue is rendered, because the ones the
    // description points at are drawn where it points at them.
    let mut ctx = session.render.clone();
    let mut drawn = Vec::new();
    if fields.is_empty() {
        let (inline, used) = inline_images(&client, key, issue.description.as_deref(), &ctx).await;
        ctx.inline = inline;
        drawn = used;
    }

    let rendered = match ctx.format {
        Format::Text if !fields.is_empty() => Ok(text::issue_selected(&issue, fields)),
        Format::Text => Ok(text::issue(&issue, &ctx)),
        Format::JsonRaw => machine(&raw, Format::JsonRaw),
        other => machine(&issue, other),
    };

    match rendered {
        Ok(text) => {
            emit(&text);
            // Whatever the description did not point at is still worth seeing,
            // and it goes after the issue because nothing said where it belongs.
            draw_remaining_images(&client, key, &drawn, &ctx).await;
            ExitCode::Success
        }
        Err(error) => report(&error, ExitCode::Failure),
    }
}

async fn fetch_issue(
    client: &crate::api::Client,
    key: &str,
    with_links: bool,
) -> Result<(Issue, serde_json::Value), ExitCode> {
    let (mut issue, raw) = client
        .issue(key)
        .await
        .map_err(|error| report(&error, error.exit_code()))?;
    if with_links {
        // Failure on the links endpoint must not hide the issue itself.
        match client.issue_links(key).await {
            Ok(links) => issue.links = links,
            Err(error) => tracing::warn!(%error, "could not fetch links"),
        }
    }
    Ok((issue, raw))
}

/// How many unreferenced images are drawn after an issue before it stops and
/// names the rest.
///
/// A screenshot is worth the space; six of them are a wall between the reader
/// and the next command. The rest are one `attachment show` away.
const IMAGES_SHOWN: usize = 4;

/// Whether this command may draw at all, and how wide.
///
/// Nothing is drawn for a pipe, an agent, a `--format` other than text, a
/// terminal without a graphics protocol, or `--no-images`. In every one of
/// those cases the attachments are not requested either, so the cheap path
/// costs exactly what it did before.
fn drawing(ctx: &crate::render::Context) -> Option<image::Protocol> {
    if !ctx.images || !ctx.is_human() || ctx.format != Format::Text {
        return None;
    }
    image::protocol()
}

/// Fetch and draw the pictures the description points at.
///
/// Returns them keyed by the URL as written, plus the ids that were used, so
/// the caller knows which attachments have already been shown.
///
/// Only attachments are drawn. A description can name any URL it likes, and
/// following one would turn reading an issue into fetching whatever an issue's
/// author decided this tool should fetch — with the client's own credentials,
/// at that. The reference has to resolve to a file already attached to this
/// issue, or it stays the markdown it was.
async fn inline_images(
    client: &crate::api::Client,
    key: &str,
    description: Option<&str>,
    ctx: &crate::render::Context,
) -> (image::Inline, Vec<String>) {
    let mut inline = image::Inline::default();
    let mut used = Vec::new();

    let Some(protocol) = drawing(ctx) else {
        return (inline, used);
    };
    let Some(description) = description else {
        return (inline, used);
    };
    let references = crate::render::body::markdown::image_references(description);
    if references.is_empty() {
        return (inline, used);
    }

    let attachments = match client.attachments(key).await {
        Ok(attachments) => attachments,
        Err(error) => {
            tracing::warn!(%error, "could not fetch attachments");
            return (inline, used);
        }
    };

    // Two columns for the margin bar the quoted block puts on every line.
    let width = ctx.width.saturating_sub(2);

    for (alt, url) in references {
        let Some(attachment) = attachment_for(&attachments, url) else {
            tracing::debug!(url, "no attachment matches this image reference");
            continue;
        };
        let Some(picture) = fetch_picture(client, attachment, protocol, width).await else {
            continue;
        };

        used.push(attachment.id.clone());
        // The caption names the file, because the alt text is what the author
        // said and the filename is what `attachment show` and `download` take.
        let caption = if alt.is_empty() {
            attachment.name.clone()
        } else {
            format!("{alt} — {}", attachment.name)
        };
        inline.insert(url.to_owned(), image::Picture { caption, ..picture });
    }

    (inline, used)
}

/// The attachment a markdown image URL refers to.
///
/// Tracker writes these as `/ajax/v2/attachments/29?inline=true`, so the id is
/// the last path segment; a description written by hand may name the file
/// instead. Both are matched against what is actually attached to this issue,
/// and nothing else is followed.
fn attachment_for<'a>(
    attachments: &'a [crate::api::models::Attachment],
    url: &str,
) -> Option<&'a crate::api::models::Attachment> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').find(|segment| !segment.is_empty())?;

    attachments
        .iter()
        .find(|attachment| attachment.id == last || attachment.name == last)
}

/// Download one attachment and turn it into a picture, if it is one.
async fn fetch_picture(
    client: &crate::api::Client,
    attachment: &crate::api::models::Attachment,
    protocol: image::Protocol,
    width: usize,
) -> Option<image::Picture> {
    let url = attachment.content.as_deref()?;
    let bytes = match client.download(url).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, id = attachment.id, "could not download attachment");
            return None;
        }
    };

    // The declared type is a claim; the bytes are the fact. Drawing on the
    // claim alone would hand a terminal whatever a file said it was.
    let kind = image::Kind::of(&bytes)?;
    if !protocol.carries(kind) {
        return None;
    }

    Some(image::Picture {
        escape: image::draw(protocol, &bytes, &attachment.name, width),
        caption: attachment.name.clone(),
    })
}

/// Draw the image attachments the description never mentioned.
///
/// Failures are logged and swallowed. The caller asked for an issue and already
/// has it; losing a picture is a smaller loss than replacing the issue with an
/// error about one.
async fn draw_remaining_images(
    client: &crate::api::Client,
    key: &str,
    already_drawn: &[String],
    ctx: &crate::render::Context,
) {
    let Some(protocol) = drawing(ctx) else {
        return;
    };

    let attachments = match client.attachments(key).await {
        Ok(attachments) => attachments,
        Err(error) => {
            tracing::warn!(%error, "could not fetch attachments");
            return;
        }
    };

    // The declared type decides what is worth downloading; the bytes decide
    // what is actually drawn. Trusting the declaration alone would fetch a
    // 40 MB video that claimed to be a PNG.
    let images: Vec<_> = attachments
        .iter()
        .filter(|attachment| !already_drawn.contains(&attachment.id))
        .filter(|attachment| {
            attachment
                .mimetype
                .as_deref()
                .is_some_and(|kind| kind.starts_with("image/"))
        })
        .collect();

    for attachment in images.iter().take(IMAGES_SHOWN) {
        if let Some(picture) = fetch_picture(client, attachment, protocol, ctx.width).await {
            emit(&picture.escape);
            emit(&format!("{}\n", picture.caption));
        }
    }

    if images.len() > IMAGES_SHOWN {
        emit(&format!(
            "{} more image(s): ytcli attachment show {key} <id>\n",
            images.len() - IMAGES_SHOWN
        ));
    }
}

pub(super) async fn links(target: &str, relationships: bool, session: &Session) -> ExitCode {
    if relationships && session.render.format != Format::Text {
        return report(
            &"--relationships requires text output",
            ExitCode::ConfirmationRequired,
        );
    }
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let key = key.as_str();

    match client.issue_links(key).await {
        Ok(links) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::links(key, &links, relationships)),
                Format::JsonRaw => machine(&links, Format::Json),
                other => machine(&links, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

pub(super) async fn remote_links(target: &str, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let key = key.as_str();

    match client.issue_remote_links(key).await {
        Ok(links) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::remote_links(key, &links, &session.render)),
                Format::JsonRaw => machine(&links, Format::Json),
                other => machine(&links, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

pub(super) async fn comments(target: &str, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let key = key.as_str();

    match client.issue_comments(key).await {
        Ok(comments) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::comments(key, &comments, &session.render)),
                Format::JsonRaw => machine(&comments, Format::Json),
                other => machine(&comments, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// What changed, and who changed it.
pub(super) async fn changelog(target: &str, limit: u32, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let key = key.as_str();

    match client.changelog(key, limit.max(1)).await {
        Ok(changes) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::changelog(key, &changes, &session.render)),
                Format::JsonRaw => machine(&changes, Format::Json),
                other => machine(&changes, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::Attachment;

    fn attachment(id: &str, name: &str) -> Attachment {
        Attachment {
            id: id.to_owned(),
            name: name.to_owned(),
            size: None,
            mimetype: Some("image/png".to_owned()),
            author: None,
            created_at: None,
            content: Some("https://api.tracker.yandex.net/x".to_owned()),
        }
    }

    /// The form Tracker actually writes into a description.
    #[test]
    fn an_attachment_url_resolves_by_its_last_path_segment() {
        let attachments = [attachment("29", "screenshot.png")];

        assert_eq!(
            attachment_for(&attachments, "/ajax/v2/attachments/29?inline=true").map(|a| &a.id),
            Some(&"29".to_owned())
        );
        assert_eq!(
            attachment_for(&attachments, "/ajax/v2/attachments/29/").map(|a| &a.id),
            Some(&"29".to_owned())
        );
        // A description written by hand names the file instead.
        assert_eq!(
            attachment_for(&attachments, "screenshot.png").map(|a| &a.id),
            Some(&"29".to_owned())
        );
    }

    /// A description can name any URL its author likes. Following one would
    /// turn reading an issue into fetching whatever that author chose — with
    /// this client's own credentials attached. Only files already on the issue
    /// are drawn; everything else stays the markdown it was.
    #[test]
    fn a_url_that_is_not_an_attachment_of_this_issue_is_not_followed() {
        let attachments = [attachment("29", "screenshot.png")];

        assert!(attachment_for(&attachments, "https://example.com/evil.png").is_none());
        assert!(attachment_for(&attachments, "/ajax/v2/attachments/30").is_none());
        assert!(attachment_for(&attachments, "http://169.254.169.254/latest/meta-data").is_none());
    }
}
