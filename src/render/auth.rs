//! Accounts and profiles: `auth status`, and the sign-in prompt.
//!
//! The status report is fetched a profile at a time and printed as it arrives,
//! because a slow organisation should not hold back the lines of a fast one.
//! So these are the report's pieces rather than one view: the command asks the
//! network, and each answer comes here to be worded.

use std::fmt::Write as _;
use std::path::Path;

use crate::api::Queue;
use crate::api::models::{Entity, Page, User};
use crate::config::{Access, Profile};
use crate::render::Context;
use crate::render::style::{Painter, Palette};
use crate::secrets::Origin;

/// Where the configuration came from, and which `YTCLI_` variables lay over it.
///
/// Variable **names** only. One of them holds a token, and a diagnostic that
/// prints credentials is a diagnostic nobody can paste into a bug report.
#[must_use]
pub fn sources(config_file: &Path, from: &str, overriding: &[String], ctx: &Context) -> String {
    let paint = ctx.painter();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} {} ({})",
        paint.paint("config:", Palette::label()),
        config_file.display(),
        paint.paint(from, Palette::label()),
    );
    if !overriding.is_empty() {
        let _ = writeln!(
            out,
            "{} {}",
            paint.paint("environment:", Palette::label()),
            overriding.join(", "),
        );
    }
    out
}

/// A profile's heading and the two lines under it: its note, then what it
/// points at. `from` names where the choice of the active profile came from.
#[must_use]
pub fn profile(
    name: &str,
    from: Option<&str>,
    profile: &Profile,
    access: Option<Access>,
    overridden: bool,
    ctx: &Context,
) -> String {
    let paint = ctx.painter();
    let mut out = String::new();
    let source = from.map_or_else(String::new, |from| format!(" (from {from})"));
    let marks = if from.is_some() { "  [active]" } else { "" };
    let _ = writeln!(
        out,
        "{} {}{}{}",
        paint.paint("profile", Palette::label()),
        paint.paint(name, Palette::key()),
        paint.paint(&source, Palette::label()),
        paint.paint(marks, Palette::ok()),
    );

    if let Some(description) = profile.description.as_deref() {
        let _ = writeln!(
            out,
            "  {} {description}",
            paint.paint("note:", Palette::label()),
        );
    }

    let _ = writeln!(
        out,
        "  {} {}   {} {} ({:?})   {} {}   {} {}",
        paint.paint("account:", Palette::label()),
        profile.account,
        paint.paint("org:", Palette::label()),
        profile.org_id,
        profile.org_kind,
        paint.paint("queue:", Palette::label()),
        profile.default_queue.as_deref().unwrap_or("-"),
        paint.paint("access:", Palette::label()),
        access_of(access, overridden),
    );
    out
}

/// What the token may do, as recorded at sign-in.
///
/// `YTCLI_TOKEN` stands in for every account's stored token, so what was
/// recorded for that token says nothing about the one actually in use.
fn access_of(access: Option<Access>, overridden: bool) -> &'static str {
    match access {
        Some(access) if !overridden => access.name(),
        _ => "unknown",
    }
}

/// How a profile's token fared.
#[derive(Debug, Clone, Copy)]
pub enum Token<'a> {
    /// No token stored for the account.
    Missing,
    /// Tracker refused it.
    Rejected,
    /// It works, and this is who it belongs to.
    Works { origin: Origin, user: &'a User },
}

/// The token line of a profile.
#[must_use]
pub fn token(token: Token<'_>, ctx: &Context) -> String {
    let paint = ctx.painter();
    let label = paint.paint("token:", Palette::label());
    match token {
        Token::Missing => format!("  {label} {}\n", paint.paint("missing", Palette::bad())),
        Token::Rejected => format!("  {label} {}\n", paint.paint("rejected", Palette::bad())),
        Token::Works { origin, user } => {
            // Which token answered. Without this the reader has no way to tell
            // that every profile is being read through one identity; and it is
            // named either way, because an unlabelled answer to "where did this
            // credential come from" is only obvious to whoever wrote the tool.
            let via = match origin {
                Origin::Environment => " (from YTCLI_TOKEN)",
                Origin::Keychain => " (from keychain)",
            };
            format!(
                "  {label} {}{via}   {} {}{}\n",
                paint.paint("ok", Palette::ok()),
                paint.paint("user:", Palette::label()),
                user.login.as_deref().unwrap_or(&user.id),
                user.display
                    .as_deref()
                    .map_or_else(String::new, |display| format!(" ({display})")),
            )
        }
    }
}

/// Whether the token was granted the Wiki, which is what people need to know
/// before their first `wiki` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wiki {
    Reachable,
    /// The token lacks `wiki:read`.
    NoAccess,
    /// The organisation has never opened the Wiki.
    NotEnabled,
    /// It could not be told.
    Unknown,
}

/// What a profile can see. Every lookup is best-effort, so each part is
/// optional: a profile without access to projects still reports its queues.
#[derive(Debug, Clone, Copy)]
pub struct Reach<'a> {
    pub queues: Option<&'a [Queue]>,
    pub projects: Option<&'a Page<Entity>>,
    pub goals: Option<&'a Page<Entity>>,
    pub open_issues: Option<u64>,
    pub wiki: Wiki,
}

/// The lines under a working token: counts, then the projects and queues by
/// name, then the Wiki.
#[must_use]
pub fn reach(reach: &Reach<'_>, ctx: &Context) -> String {
    let paint = ctx.painter();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "  {} {}   {} {}   {} {}   {} {}",
        paint.paint("queues:", Palette::label()),
        reach
            .queues
            .map_or_else(|| "-".to_owned(), |queues| queues.len().to_string()),
        paint.paint("projects:", Palette::label()),
        reach.projects.map_or_else(|| "-".to_owned(), count_of),
        paint.paint("goals:", Palette::label()),
        reach.goals.map_or_else(|| "-".to_owned(), count_of),
        paint.paint("my open issues:", Palette::label()),
        reach
            .open_issues
            .map_or_else(|| "-".to_owned(), |count| count.to_string()),
    );

    if let Some(projects) = reach.projects.filter(|page| !page.items.is_empty()) {
        let names: Vec<String> = projects
            .items
            .iter()
            .map(|project| {
                project.short_id.map_or_else(
                    || project.summary.clone(),
                    |id| format!("{} ({id})", project.summary),
                )
            })
            .collect();
        let more = projects
            .total
            .unwrap_or(names.len() as u64)
            .saturating_sub(names.len() as u64);
        let _ = writeln!(
            out,
            "  {} {}{}",
            paint.paint("projects:", Palette::label()),
            names.join(", "),
            more_than(more)
        );
    }

    if let Some(queues) = reach.queues.filter(|queues| !queues.is_empty()) {
        let keys: Vec<&str> = queues
            .iter()
            .take(8)
            .map(|queue| queue.key.as_str())
            .collect();
        let more = queues.len().saturating_sub(keys.len()) as u64;
        let _ = writeln!(
            out,
            "  {} {}{}",
            paint.paint("queues:", Palette::label()),
            keys.join(", "),
            more_than(more)
        );
    }

    let wiki = match reach.wiki {
        Wiki::Reachable => paint.paint("ok", Palette::ok()),
        Wiki::NoAccess => paint.paint(
            "no access — the token lacks wiki:read; sign in again with `ytcli auth login`",
            Palette::warn(),
        ),
        Wiki::NotEnabled => paint.paint(
            "not set up in this organisation — open https://wiki.yandex.ru once to start it",
            Palette::warn(),
        ),
        Wiki::Unknown => "-".to_owned(),
    };
    let _ = writeln!(out, "  {} {wiki}", paint.paint("wiki:", Palette::label()));
    out
}

fn count_of<T>(page: &Page<T>) -> String {
    page.total
        .map_or_else(|| page.items.len().to_string(), |total| total.to_string())
}

fn more_than(more: u64) -> String {
    if more > 0 {
        format!(", +{more} more")
    } else {
        String::new()
    }
}

/// The queue keys that mean two different things, each with the profiles that
/// see it: a blank line, then a warning per key.
#[must_use]
pub fn collisions(ambiguous: &[(&str, &[String])], ctx: &Context) -> String {
    let mut out = String::from("\n");
    for (key, profiles) in ambiguous {
        out.push_str(&warning(
            &format!(
                "queue {key} is visible in {} — in different organisations, so a bare {key}-1 will be refused; write {}/{key}-1",
                profiles.join(" and "),
                profiles.first().map_or("profile", String::as_str),
            ),
            ctx,
        ));
    }
    out
}

/// A line that starts with a painted `warning:`.
#[must_use]
pub fn warning(text: &str, ctx: &Context) -> String {
    format!(
        "{} {text}\n",
        ctx.painter().paint("warning:", Palette::warn())
    )
}

/// A line of advice, in the colour of a label.
#[must_use]
pub fn hint(text: &str, ctx: &Context) -> String {
    format!("{}\n", ctx.painter().paint(text, Palette::label()))
}

/// The three steps of signing in with a device code.
///
/// Laid out for someone who has never heard of a device code: the code on a
/// line of its own, where it can be found and double-clicked, and the page as
/// a link a terminal will actually open. `human` says whether stderr is a
/// terminal, since this goes there before any context exists.
#[must_use]
pub fn sign_in(user_code: &str, url: &str, expires_in: Option<u64>, human: bool) -> String {
    let paint = Painter::for_stream(human);
    let expires = expires_in.map_or_else(String::new, |seconds| {
        format!("   (expires in {} min)", seconds.div_ceil(60))
    });
    format!(
        "\n{}\n\n  1. Copy the code   {}\n  2. Open the page   {}{}\n  3. Paste the code there and allow access for ytcli\n\n  {}\n\n",
        paint.paint("Sign in with Yandex", Palette::heading()),
        paint.paint(user_code, Palette::key()),
        paint.link(url),
        paint.paint(&expires, Palette::label()),
        // The one way this flow is abused: someone else's code, sent with a
        // plausible reason, grants them the token.
        paint.paint(
            "Only confirm a code you started here yourself.",
            Palette::label()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded access is shown only for the token it was recorded for.
    #[test]
    fn access_is_unknown_unless_recorded_for_the_token_in_use() {
        assert_eq!(access_of(Some(Access::Read), false), "read");
        assert_eq!(access_of(Some(Access::Write), false), "write");
        assert_eq!(access_of(None, false), "unknown");
        assert_eq!(access_of(Some(Access::Read), true), "unknown");
    }
}
