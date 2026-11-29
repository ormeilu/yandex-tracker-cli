//! Who may do what on a page.

use super::{done, failed, finish, gated, named};
use crate::cli::{Session, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, wiki as render};

/// Who can read and edit a page.
pub(super) async fn show_access(page: &str, session: &Session) -> ExitCode {
    let slug = match named(page) {
        Ok(slug) => slug,
        Err(code) => return code,
    };
    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    match client.wiki_access(&slug).await {
        Ok(found) => finish(match session.render.format {
            Format::Text => Ok(render::access(&found, &session.render)),
            Format::JsonRaw => machine(&found, Format::Json),
            other => machine(&found, other),
        }),
        Err(error) => failed(&error),
    }
}

/// Whom a grant is for, as it was named.
pub(super) enum Grantee<'a> {
    /// A login, whose ids Tracker knows.
    Login(&'a str),
    Uid(&'a str),
    CloudUid(&'a str),
    /// `SOURCE:ID`.
    Group(&'a str),
}

/// Give a user or a group a role on a page.
///
/// The Wiki takes an id, and people know logins; so a login is looked up in
/// Tracker, which is in the same organisation. That lookup is a request, and
/// it happens after the gate, so a dry run shows where the id will go rather
/// than making it.
pub(super) async fn grant(
    page: &str,
    role: &str,
    who: Grantee<'_>,
    no_inherit: bool,
    allow_selflock: bool,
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

    let mut body = serde_json::json!({ "role": role });
    let named_as = match who {
        Grantee::Login(login) => {
            body["user"] =
                serde_json::json!({ "uid": format!("<Yandex ID of {login}, from Tracker>") });
            login.to_owned()
        }
        Grantee::Uid(uid) => {
            body["user"] = serde_json::json!({ "uid": uid });
            format!("uid {uid}")
        }
        Grantee::CloudUid(id) => {
            body["user"] = serde_json::json!({ "cloud_uid": id });
            format!("cloud uid {id}")
        }
        Grantee::Group(spec) => {
            let Some((source, id)) = spec.split_once(':').filter(|(source, id)| {
                matches!(*source, "dir" | "cloud" | "com" | "staff") && !id.is_empty()
            }) else {
                return report(
                    &format!(
                        "--group takes SOURCE:ID, the source one of dir, cloud, com, staff; got `{spec}`"
                    ),
                    ExitCode::ConfirmationRequired,
                );
            };
            body["group"] = serde_json::json!({ "id": id, "src": source });
            format!("group {id}")
        }
    };
    if no_inherit {
        body["inheritance"] = serde_json::Value::String("not_inherited".to_owned());
    }
    if let Some(code) = gated(
        &format!("grant {role} on wiki page `{slug}` to {named_as}"),
        &body,
        false,
        session,
    ) {
        return code;
    }

    let identities = match who {
        Grantee::Login(login) => match client.user(login).await {
            Ok(person) => {
                let identities = identities_of(&person);
                if identities.is_empty() {
                    return report(
                        &format!(
                            "Tracker knows {login} but gives no id for them; pass --uid or \
                             --cloud-uid"
                        ),
                        ExitCode::NotFound,
                    );
                }
                identities
            }
            Err(error) => return failed(&error),
        },
        _ => vec![(body["user"].clone(), String::new())],
    };
    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };

    // A refusal with `USER_NOT_FOUND` granted nothing, so the next id Tracker
    // has for the person can be tried without risking a second grant.
    let mut tried = Vec::new();
    for (identity, label) in identities {
        if !identity.is_null() {
            body["user"] = identity;
        }
        match client.wiki_grant(id, &body, allow_selflock).await {
            Ok(entry) => {
                return done(
                    session,
                    format!(
                        "granted {role} on {slug} to {named_as} (access {})\n",
                        entry.id
                    ),
                    &serde_json::json!({
                        "action": "granted", "slug": slug, "role": role, "who": named_as,
                        "access": entry.id
                    }),
                );
            }
            Err(error) if is_user_not_found(&error) => tried.push(label),
            Err(error) => return failed(&error),
        }
    }
    report(&user_not_found(&slug, &who, &tried), ExitCode::ApiRejected)
}

/// Every id Tracker has for a person, in the order the Wiki is likeliest to
/// know them by: the Yandex ID, then the Identity Hub id, then Tracker's own.
///
/// In a Yandex 360 organisation Tracker's `uid` is its own number and the Wiki
/// refuses it; the Yandex ID is what the Wiki calls `uid`.
pub(super) fn identities_of(
    person: &crate::api::models::Person,
) -> Vec<(serde_json::Value, String)> {
    let mut identities: Vec<(serde_json::Value, String)> = Vec::new();
    if let Some(id) = &person.passport_uid {
        identities.push((serde_json::json!({ "uid": id }), format!("Yandex ID {id}")));
    }
    if let Some(id) = &person.cloud_uid {
        identities.push((
            serde_json::json!({ "cloud_uid": id }),
            format!("cloud uid {id}"),
        ));
    }
    if !person.uid.is_empty() && person.passport_uid.as_deref() != Some(person.uid.as_str()) {
        identities.push((
            serde_json::json!({ "uid": person.uid }),
            format!("Tracker uid {}", person.uid),
        ));
    }
    identities
}

/// The Wiki answers a grant with `USER_NOT_FOUND` for a user who plainly
/// exists: when it was given an id it does not key users on, and when the
/// caller may not manage access on the page. Read literally, the code sends
/// people to check an identity that may be fine.
pub(super) fn is_user_not_found(error: &crate::api::error::ApiError) -> bool {
    matches!(
        error,
        crate::api::error::ApiError::WikiRejected { status, message }
            if status.as_u16() == 400 && message.contains("USER_NOT_FOUND")
    )
}

/// What to say once every id has been refused.
///
/// Authorship is blamed only when the id question is settled: after every id
/// Tracker has for a login. An id passed by hand may simply be the wrong kind.
pub(super) fn user_not_found(slug: &str, who: &Grantee<'_>, tried: &[String]) -> String {
    let authors = format!(
        "only authors of a page may grant, so ask one of those `ytcli wiki access {slug}` lists"
    );
    match who {
        Grantee::Login(login) => format!(
            "the Wiki did not accept {login} for a grant on `{slug}` (USER_NOT_FOUND) under any \
             id Tracker has for them ({}). With every id refused, you are likely not allowed \
             to manage access here: {authors}",
            tried.join(", ")
        ),
        Grantee::Uid(uid) => format!(
            "the Wiki did not accept uid {uid} for a grant on `{slug}` (USER_NOT_FOUND). It \
             wants the Yandex ID, which Tracker calls passportUid and `ytcli user get LOGIN` \
             shows as `yandex id`; `--user LOGIN` looks it up. If the id is right, {authors}"
        ),
        Grantee::CloudUid(id) => format!(
            "the Wiki did not accept cloud uid {id} for a grant on `{slug}` (USER_NOT_FOUND). \
             `--user LOGIN` tries every id Tracker has. If the id is right, {authors}"
        ),
        Grantee::Group(_) => format!(
            "the Wiki did not accept this group for a grant on `{slug}` (USER_NOT_FOUND); \
             {authors}"
        ),
    }
}

/// Change one grant.
pub(super) async fn regrant(
    page: &str,
    access: &str,
    body: &serde_json::Value,
    allow_selflock: bool,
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
    if let Some(code) = gated(
        &format!("change access {access} on wiki page `{slug}`"),
        body,
        false,
        session,
    ) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    match client.wiki_regrant(id, access, body, allow_selflock).await {
        Ok(entry) => {
            let role = if entry.role.is_empty() {
                "-"
            } else {
                &entry.role
            };
            done(
                session,
                format!("changed access {access} on {slug}: {role}\n"),
                &serde_json::json!({
                    "action": "changed access", "slug": slug, "access": access, "role": entry.role
                }),
            )
        }
        Err(error) => failed(&error),
    }
}

/// Remove one grant, or — with no grant named — every personal one, which
/// is a larger mistake to make by accident and so needs `--yes`.
pub(super) async fn revoke(
    page: &str,
    access: Option<&str>,
    allow_selflock: bool,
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
    let (action, body) = match access {
        Some(access) => (
            format!("revoke access {access} on wiki page `{slug}`"),
            serde_json::json!({ "access": access }),
        ),
        None => (
            format!("revoke every personal access on wiki page `{slug}`"),
            serde_json::json!({ "access": "all personal" }),
        ),
    };
    if let Some(code) = gated(&action, &body, access.is_none(), session) {
        return code;
    }

    let id = match client.wiki_page_id(&slug).await {
        Ok(id) => id,
        Err(error) => return failed(&error),
    };
    match client.wiki_revoke(id, access, allow_selflock).await {
        Ok(()) => done(
            session,
            match access {
                Some(access) => format!("revoked access {access} on {slug}\n"),
                None => format!("revoked every personal access on {slug}\n"),
            },
            &serde_json::json!({ "action": "revoked", "slug": slug, "access": access }),
        ),
        Err(error) => failed(&error),
    }
}
