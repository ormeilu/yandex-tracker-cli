//! Time spent: worklog writes, and the timers that become worklogs on stop.

use crate::cli::work::issue::{TimerCommand, WorklogCommand, delete_with_gate, finish};
use crate::cli::write::{Gate, Intent, check};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::{Format, machine, text};
use std::io::Write as _;

pub(super) async fn worklog_write(command: &WorklogCommand, session: &Session) -> ExitCode {
    match command {
        WorklogCommand::Add {
            key,
            duration,
            comment,
            start,
        } => {
            let (client, key) = match session.client_for(key).await {
                Ok(pair) => pair,
                Err(code) => return code,
            };

            let iso = match crate::api::duration::to_iso8601(duration) {
                Ok(iso) => iso,
                Err(error) => return report(&error, ExitCode::ConfirmationRequired),
            };

            let mut body = serde_json::Map::new();
            body.insert("duration".to_owned(), serde_json::json!(iso));
            // Tracker requires a start; "now" is what somebody logging time at
            // the end of the work means, and it is what they would type.
            body.insert(
                "start".to_owned(),
                serde_json::json!(start.clone().unwrap_or_else(now_for_tracker)),
            );
            if let Some(comment) = comment {
                body.insert("comment".to_owned(), serde_json::json!(comment));
            }
            let body = serde_json::Value::Object(body);

            let targets = [key.clone()];
            let intent = Intent {
                action: &format!("log {duration} against {key}"),
                targets: &targets,
                body: &body,
                always_confirm: false,
            };
            if let Gate::Stop(code) = check(&intent, session) {
                return code;
            }

            match client.add_worklog(&key, &body).await {
                Ok(entry) => {
                    emit(&format!(
                        "{key} worklog {} {}\n",
                        entry.id,
                        crate::api::duration::human(&entry.duration)
                    ));
                    ExitCode::Success
                }
                Err(error) => {
                    let code = error.exit_code();
                    report(&error, code)
                }
            }
        }
        WorklogCommand::Edit {
            key,
            id,
            duration,
            comment,
        } => worklog_edit(key, id, duration.as_deref(), comment.as_deref(), session).await,
        WorklogCommand::Delete { key, id } => {
            delete_with_gate(key, id, session, "worklog", |client, key, id| {
                Box::pin(async move { client.delete_worklog(key, id).await })
            })
            .await
        }
    }
}

/// Correct an entry that is already recorded.
async fn worklog_edit(
    key: &str,
    id: &str,
    duration: Option<&str>,
    comment: Option<&str>,
    session: &Session,
) -> ExitCode {
    // Nothing to change is a mistake worth catching before a request,
    // like an update that sets no field.
    if duration.is_none() && comment.is_none() {
        return report(
            &"nothing to change: pass --duration, --comment, or both",
            ExitCode::ConfirmationRequired,
        );
    }

    let (client, key) = match session.client_for(key).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    let mut body = serde_json::Map::new();
    if let Some(duration) = duration {
        let iso = match crate::api::duration::to_iso8601(duration) {
            Ok(iso) => iso,
            Err(error) => return report(&error, ExitCode::ConfirmationRequired),
        };
        body.insert("duration".to_owned(), serde_json::json!(iso));
    }
    if let Some(comment) = comment {
        body.insert("comment".to_owned(), serde_json::json!(comment));
    }
    let body = serde_json::Value::Object(body);

    let targets = [key.clone()];
    let intent = Intent {
        action: &format!("correct worklog {id} of {key}"),
        targets: &targets,
        body: &body,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    match client.update_worklog(&key, id, &body).await {
        Ok(entry) => {
            emit(&format!(
                "{key} worklog {} {}\n",
                entry.id,
                crate::api::duration::human(&entry.duration)
            ));
            ExitCode::Success
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Now, in the form Tracker takes for a worklog start.
fn now_for_tracker() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.3f%z")
        .to_string()
}

/// Show what is being timed on this machine.
///
/// A read, and a read of a local file: no request is made, which is why it is
/// spelled `timers` and not `timer status`.
pub(super) fn timers(session: &Session) -> ExitCode {
    let store = crate::state::timers::Timers::open(&session.config_file);
    let running = store.all();
    let now = jiff::Timestamp::now();

    let rendered = match session.render.format {
        Format::Text => Ok(text::timers(&running, now, &session.render)),
        Format::JsonRaw => machine(&running, Format::Json),
        other => machine(&running, other),
    };
    finish(rendered)
}

pub(super) async fn timer(command: &TimerCommand, session: &Session) -> ExitCode {
    match command {
        TimerCommand::Start { key } => timer_start(key, session).await,
        TimerCommand::Stop { key, comment } => timer_stop(key, comment.as_deref(), session).await,
        TimerCommand::Cancel { key } => timer_cancel(key, session).await,
    }
}

/// Where the timers are kept, and what is in them.
///
/// The key is routed first even though nothing is sent: `42` has to become
/// `PROJ-42` and `work/PROJ-1` has to name its organisation, or the timer is
/// filed under something the caller will never say again.
async fn timer_store(
    target: &str,
    session: &Session,
) -> Result<
    (
        crate::api::Client,
        String,
        String,
        crate::state::timers::Timers,
    ),
    ExitCode,
> {
    let (client, key, profile) = session.routed(target).await?;
    let store = crate::state::timers::Timers::open(&session.config_file);
    Ok((client, key, profile, store))
}

async fn timer_start(target: &str, session: &Session) -> ExitCode {
    let (client, key, profile, mut store) = match timer_store(target, session).await {
        Ok(parts) => parts,
        Err(code) => return code,
    };

    let now = jiff::Timestamp::now();
    if let Err(running) = store.start(client.org(), &profile, &key, now) {
        return report(
            &format!(
                "{key} has been timed since {} — stop it, or cancel it",
                running.started
            ),
            ExitCode::ConfirmationRequired,
        );
    }
    if let Err(error) = store.save() {
        return report(
            &format!("could not record the timer: {error}"),
            ExitCode::Failure,
        );
    }

    emit(&format!("{key} timer started\n"));
    ExitCode::Success
}

async fn timer_stop(target: &str, comment: Option<&str>, session: &Session) -> ExitCode {
    let (client, key, _, mut store) = match timer_store(target, session).await {
        Ok(parts) => parts,
        Err(code) => return code,
    };

    let Some(entry) = store.get(client.org(), &key).cloned() else {
        return report(&no_timer(&store, client.org(), &key), ExitCode::NotFound);
    };

    let elapsed = jiff::Timestamp::now()
        .since(entry.started)
        .unwrap_or_default();
    let iso = crate::api::duration::from_minutes(elapsed.get_minutes());

    let mut body = serde_json::json!({ "duration": iso, "start": entry.started.to_string() });
    if let Some(comment) = comment {
        body["comment"] = serde_json::json!(comment);
    }
    let targets = [key.clone()];
    let intent = Intent {
        action: &format!("record {} on {key}", crate::api::duration::human(&iso)),
        targets: &targets,
        body: &body,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    // The timer is forgotten only once Tracker has the worklog. The other order
    // loses the time it was keeping, which is the one thing this must not do.
    match client.add_worklog(&key, &body).await {
        Ok(entry) => {
            store.take(client.org(), &key);
            if let Err(error) = store.save() {
                let mut err = anstream::stderr();
                let _ = writeln!(
                    err,
                    "the worklog was recorded; the timer file was not: {error}"
                );
            }
            emit(&format!(
                "{key} worklog {} {}\n",
                entry.id,
                crate::api::duration::human(&entry.duration)
            ));
            ExitCode::Success
        }
        Err(error) => {
            let code = error.exit_code();
            let outcome = report(&error, code);
            let mut err = anstream::stderr();
            let _ = writeln!(err, "the timer is still running; nothing was lost");
            outcome
        }
    }
}

async fn timer_cancel(target: &str, session: &Session) -> ExitCode {
    let (client, key, _, mut store) = match timer_store(target, session).await {
        Ok(parts) => parts,
        Err(code) => return code,
    };

    let Some(entry) = store.take(client.org(), &key) else {
        return report(&no_timer(&store, client.org(), &key), ExitCode::NotFound);
    };
    if let Err(error) = store.save() {
        return report(
            &format!("could not update the timers: {error}"),
            ExitCode::Failure,
        );
    }

    // How long it had been running, because dropping a number silently is how
    // somebody discovers afterwards that they lost an afternoon.
    let elapsed = jiff::Timestamp::now()
        .since(entry.started)
        .unwrap_or_default();
    let iso = crate::api::duration::from_minutes(elapsed.get_minutes());
    emit(&format!(
        "{key} timer cancelled — {} not recorded\n",
        crate::api::duration::human(&iso)
    ));
    ExitCode::Success
}

/// Why there is no timer to stop, in the words that help.
///
/// "No timer running" is true and useless when it is running in the other
/// organisation, which is exactly the case somebody hits after switching
/// profiles.
fn no_timer(store: &crate::state::timers::Timers, org: &str, key: &str) -> String {
    match store.elsewhere(org, key) {
        Some(entry) => format!(
            "no timer for {key} here; one is running through profile {} — stop it there",
            entry.profile
        ),
        None => format!("no timer running for {key}"),
    }
}
