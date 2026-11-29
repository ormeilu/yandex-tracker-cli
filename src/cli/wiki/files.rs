//! Attachments: listing, upload, delete, download.

use super::{counted, done, failed, finish, gated, named, page_size};
use crate::api::wiki::slug_of;
use crate::cli::work::attachment::safe_filename;
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, wiki as render};
use std::path::{Path, PathBuf};

/// The files attached to a page.
pub(super) async fn attachments(page: &str, cursor: Option<&str>, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client
        .wiki_attachments(&slug, cursor, page_size(session))
        .await
    {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::attachments(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Attach files to a page, one upload each.
///
/// Every file is read before the gate, so a missing one is a refusal before
/// anything is sent, and the gate can say how many bytes are about to go.
/// Each file is then attached as soon as its upload finishes: a failure part
/// way through a list leaves the earlier files attached, and says so line by
/// line, rather than losing them all.
pub(super) async fn upload(page: &str, files: &[PathBuf], session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    let mut loaded = Vec::with_capacity(files.len());
    for file in files {
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) => {
                return report(
                    &format!("cannot read {}: {error}", file.display()),
                    ExitCode::Failure,
                );
            }
        };
        let name = file.file_name().map_or_else(
            || "upload".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        loaded.push((name, bytes));
    }
    let body = serde_json::json!({
        "files": loaded
            .iter()
            .map(|(name, bytes)| serde_json::json!({ "file_name": name, "file_size": bytes.len() }))
            .collect::<Vec<_>>()
    });
    if let Some(code) = gated(
        &format!(
            "upload {} to wiki page `{slug}`",
            counted(loaded.len(), "file")
        ),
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
    // A person sees each file as it lands; a script gets one object at the
    // end, since a stream of separate JSON documents is not one it can parse.
    let mut uploaded = Vec::new();
    for (name, bytes) in &loaded {
        let upload = match sent(&client, name, bytes).await {
            Ok(upload) => upload,
            Err(code) => return code,
        };
        match client.wiki_attach(id, std::slice::from_ref(&upload)).await {
            Ok(attached) => {
                for file in attached {
                    if session.render.format == Format::Text {
                        emit(&format!(
                            "uploaded {} to {slug}: attachment {}\n",
                            file.name, file.id
                        ));
                    }
                    uploaded.push(serde_json::json!({ "name": file.name, "id": file.id }));
                }
            }
            Err(error) => {
                abandon(&client, &upload).await;
                return failed(&error);
            }
        }
    }
    if session.render.format == Format::Text {
        return ExitCode::Success;
    }
    done(
        session,
        String::new(),
        &serde_json::json!({ "action": "uploaded", "slug": slug, "attachments": uploaded }),
    )
}

/// One file through an upload session: opened, sent in parts, finished.
/// Anything failing after the session is open aborts it.
pub(super) async fn sent(
    client: &crate::api::Client,
    name: &str,
    bytes: &[u8],
) -> Result<String, ExitCode> {
    use crate::api::wiki::{UPLOAD_PART, upload_parts};

    let upload = match client.wiki_upload_start(name, bytes.len()).await {
        Ok(upload) => upload.session_id,
        Err(error) => return Err(failed(&error)),
    };
    let parts = upload_parts(bytes.len(), UPLOAD_PART);
    let walk = crate::render::progress::Walk::start(&format!("uploading {name}"));
    for (index, range) in parts.iter().enumerate() {
        walk.say(&format!(
            "uploading {name}: part {} of {}",
            index + 1,
            parts.len()
        ));
        let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let part = bytes.get(range.clone()).unwrap_or_default().to_vec();
        if let Err(error) = client.wiki_upload_part(&upload, number, part).await {
            walk.finish();
            abandon(client, &upload).await;
            return Err(failed(&error));
        }
    }
    walk.finish();
    if let Err(error) = client.wiki_upload_finish(&upload).await {
        abandon(client, &upload).await;
        return Err(failed(&error));
    }
    Ok(upload)
}

/// Give a failed upload's session back. Its own failure is not reported:
/// the error worth showing is the one that made it necessary.
pub(super) async fn abandon(client: &crate::api::Client, upload: &str) {
    let _ = client.wiki_upload_abort(upload).await;
}

/// Delete a file attached to a page. The Wiki keeps nothing to restore it
/// from, so it needs `--yes`.
pub(super) async fn delete_attachment(page: &str, file: &str, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };
    let body = serde_json::json!({ "file": file });
    if let Some(code) = gated(
        &format!("delete attachment `{file}` from wiki page `{slug}`"),
        &body,
        true,
        session,
    ) {
        return code;
    }

    let (id, found) = match client.wiki_attachment_named(&slug, file).await {
        Ok(pair) => pair,
        Err(error) => return failed(&error),
    };
    match client.wiki_delete_attachment(id, found.id).await {
        Ok(()) => done(
            session,
            format!(
                "deleted attachment {} ({}) from {slug}\n",
                found.name, found.id
            ),
            &serde_json::json!({
                "action": "deleted attachment", "slug": slug, "attachment": found.id,
                "name": found.name
            }),
        ),
        Err(error) => failed(&error),
    }
}

/// Where a download's bytes come from.
enum Source {
    Attachment { page: i64, file: u64 },
    Address(String),
}

/// Write one file into a directory the caller named.
///
/// The file keeps its own name, cleaned of anything that could steer it out of
/// that directory, exactly as Tracker's downloads do. The destination is
/// checked before a byte is fetched.
pub(super) async fn download(
    page: &str,
    file: Option<&str>,
    out: &Path,
    force: bool,
    session: &Session,
) -> ExitCode {
    let target = slug_of(page);
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    let (name, source) = if let Some(file) = file {
        let slug = match named(page) {
            Ok(slug) => slug,
            Err(code) => return code,
        };
        match client.wiki_attachment_named(&slug, file).await {
            Ok((page, found)) => (
                safe_filename(&found.name, &found.id.to_string()),
                Source::Attachment {
                    page,
                    file: found.id,
                },
            ),
            Err(error) => {
                let code = error.exit_code();
                return report(&error, code);
            }
        }
    } else if let Some((_, name)) = target.split_once("/.files/") {
        (
            safe_filename(name, "download"),
            Source::Address(target.clone()),
        )
    } else {
        return report(
            &format!(
                "`{page}` is a page, not a file: name the file too (`wiki attachments` lists them), \
                 or pass the file's address, <slug>/.files/<name>"
            ),
            ExitCode::ConfirmationRequired,
        );
    };

    let destination = out.join(name);
    if destination.exists() && !force {
        return report(
            &format!(
                "{} already exists; pass --force to overwrite",
                destination.display()
            ),
            ExitCode::ConfirmationRequired,
        );
    }

    let fetched = match &source {
        Source::Attachment { page, file } => client.wiki_attachment_bytes(*page, *file).await,
        Source::Address(path) => client.wiki_file_bytes(path).await,
    };
    let bytes = match fetched {
        Ok(bytes) => bytes,
        Err(error) => {
            let code = error.exit_code();
            return report(&error, code);
        }
    };

    if let Err(error) = std::fs::create_dir_all(out) {
        return report(&error, ExitCode::Failure);
    }
    if let Err(error) = std::fs::write(&destination, &bytes) {
        return report(&error, ExitCode::Failure);
    }

    done(
        session,
        format!("{}\n", destination.display()),
        &serde_json::json!({ "action": "downloaded", "path": destination }),
    )
}
