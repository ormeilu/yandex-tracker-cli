//! Changing issues: create, update, transition and move, one at a time or
//! as one bulk change, and the refusals that say which field was wrong.

use crate::cli::work::issue::{body_text, finish, read_from, resolve_all};
use crate::cli::write::{Gate, Intent, Me, check, is_me, mentions_me, parse_assignment};
use crate::cli::{Session, emit, report};
use crate::exit::ExitCode;
use crate::render::{self, Format, machine, text};
use std::io::Write as _;

/// The description a write should carry, from whichever way it was given.
///
/// A description is the field most likely to hold quotes, newlines and
/// markdown, and the one people most often already have in a file. Both ways at
/// once is an error rather than a precedence rule: guessing which one was meant
/// is how the wrong text gets written.
fn description_of(inline: Option<&str>, file: Option<&str>) -> Result<Option<String>, ExitCode> {
    match (inline, file) {
        (Some(_), Some(_)) => Err(report(
            &"pass either --description or --description-file, not both",
            ExitCode::ConfirmationRequired,
        )),
        (Some(text), None) => body_text(text).map(Some),
        (None, Some(path)) => match read_from(path) {
            Ok(text) => Ok(Some(text)),
            Err(code) => Err(code),
        },
        (None, None) => Ok(None),
    }
}

pub(super) async fn create(
    queue: Option<&str>,
    changes: &Changes<'_>,
    session: &Session,
) -> ExitCode {
    let Some(queue) = queue.or_else(|| session.default_queue()) else {
        return report(
            &"no queue given: pass --queue or pin one in .tracker.toml",
            ExitCode::ConfirmationRequired,
        );
    };

    // The queue is what the announcement names; a `--set queue=` that quietly
    // sent the issue somewhere else would make that line wrong.
    if changes
        .set
        .iter()
        .any(|raw| raw.starts_with("queue=") || raw.starts_with("queue:="))
    {
        return report(
            &"the queue is --queue, not --set queue=",
            ExitCode::ConfirmationRequired,
        );
    }

    let client = match session.client() {
        Ok(client) => client,
        Err(code) => return code,
    };

    let mut me = Me::new(&client, vec![queue.to_owned()]);
    let mut body = match fields_of(changes, &mut me).await {
        Ok(fields) => fields,
        Err(code) => return code,
    };
    body.insert("queue".to_owned(), serde_json::json!({ "key": queue }));
    let body = serde_json::Value::Object(body);

    let intent = Intent {
        action: &format!("create an issue in {queue}"),
        targets: &[],
        body: &body,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    match client.create_issue(&body).await {
        Ok(issue) => {
            emit(&format!("{}  {}\n", issue.key, issue.summary));
            ExitCode::Success
        }
        Err(error) => write_failed(&error, Some(queue)),
    }
}

/// Report a refused write, and say where to look when it was the priority.
///
/// `dict list` shows the organisation's priorities, and a queue may accept
/// only some of them. Neither the refusal nor any endpoint says which, so the
/// hint names the value the queue is known to accept: the one it starts
/// issues with.
fn write_failed(error: &crate::api::error::ApiError, queue: Option<&str>) -> ExitCode {
    let code = error.exit_code();
    if let crate::api::error::ApiError::Rejected { message, .. } = error
        && message.to_lowercase().contains("priority")
    {
        let queue = queue.unwrap_or("<QUEUE>");
        return report(
            &format!(
                "{error} — `dict list` shows the organisation's priorities and a queue may \
                 accept fewer; `ytcli queue get {queue}` names the one it starts issues with"
            ),
            code,
        );
    }
    report(error, code)
}

/// The fields an `issue create` or `issue update` was asked to write, in the
/// words it was asked in.
///
/// One struct rather than seven arguments: they are one thought — the change
/// itself, which is built once and applied to every key.
#[derive(Debug)]
pub(super) struct Changes<'a> {
    pub(super) summary: Option<&'a str>,
    pub(super) description: Option<&'a str>,
    pub(super) description_file: Option<&'a str>,
    pub(super) assignee: Option<&'a str>,
    pub(super) tags: &'a [String],
    pub(super) set: &'a [String],
}

impl Changes<'_> {
    /// Whether anything here says `me`, whatever field it is in.
    fn mention_me(&self) -> bool {
        self.assignee.is_some_and(is_me)
            || self
                .set
                .iter()
                .any(|raw| parse_assignment(raw).is_ok_and(|(_, value)| mentions_me(&value)))
    }
}

/// The request body for `changes`, with `me` replaced by a login.
///
/// Every `--set` pair is parsed before anything is asked of Tracker: a
/// malformed one is the caller's to fix and costs no request to find. `--set`
/// goes in last and so wins where it overlaps a flag, because the flags are
/// shortcuts for it and the explicit spelling is the one meant.
async fn fields_of(
    changes: &Changes<'_>,
    me: &mut Me<'_>,
) -> Result<serde_json::Map<String, serde_json::Value>, ExitCode> {
    let assignments = assignments_of(changes.set)?;
    let description = description_of(changes.description, changes.description_file)?;

    let mut body = serde_json::Map::new();
    if let Some(summary) = changes.summary {
        body.insert("summary".to_owned(), serde_json::json!(summary));
    }
    if let Some(description) = description {
        body.insert("description".to_owned(), serde_json::json!(description));
    }
    if let Some(assignee) = changes.assignee {
        let assignee = me.person(assignee).await?;
        body.insert("assignee".to_owned(), serde_json::json!(assignee));
    }
    if !changes.tags.is_empty() {
        body.insert("tags".to_owned(), serde_json::json!(changes.tags));
    }
    insert_assignments(assignments, me, &mut body).await?;
    Ok(body)
}

/// Every `--set` pair, parsed, or the first one that does not parse.
fn assignments_of(set: &[String]) -> Result<Vec<(String, serde_json::Value)>, ExitCode> {
    set.iter()
        .map(|raw| {
            parse_assignment(raw).map_err(|error| report(&error, ExitCode::ConfirmationRequired))
        })
        .collect()
}

/// Add parsed `--set` pairs to a body, `me` replaced where the field holds
/// people.
async fn insert_assignments(
    assignments: Vec<(String, serde_json::Value)>,
    me: &mut Me<'_>,
    body: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<(), ExitCode> {
    for (field, value) in assignments {
        let value = me.field(&field, value).await?;
        body.insert(field, value);
    }
    Ok(())
}

/// The queues of resolved keys, each once: where a local field `me` might be
/// written to is defined.
fn queues_of(resolved: &[(crate::api::Client, String)]) -> Vec<String> {
    let mut queues: Vec<String> = Vec::new();
    for (_, key) in resolved {
        if let Some(queue) = crate::state::cache::queue_of(key)
            && !queues.iter().any(|known| known == queue)
        {
            queues.push(queue.to_owned());
        }
    }
    queues
}

/// `me` is one login per account, and keys in two organisations are written
/// through two accounts. Which of them was meant is not something to guess.
fn me_in_two_organisations() -> ExitCode {
    report(
        &"these issues are in two organisations, where `me` is not the same person; \
          name the login instead",
        ExitCode::ConfirmationRequired,
    )
}

/// Apply the same change to every named issue.
///
/// The body is built once, because the point of naming several issues is that
/// they get the same change; a per-issue variation would be several commands.
/// Targets are resolved before anything is sent, so a typo in the third key does
/// not leave the first two changed and the caller guessing.
pub(super) async fn update(
    targets: &[String],
    changes: &Changes<'_>,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    let (resolved, one_org) = match resolve_all(targets, session).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let Some((first, _)) = resolved.first() else {
        return ExitCode::Success;
    };

    if !one_org && changes.mention_me() {
        return me_in_two_organisations();
    }

    let mut me = Me::new(first, queues_of(&resolved));
    let body = match fields_of(changes, &mut me).await {
        Ok(fields) => fields,
        Err(code) => return code,
    };

    if body.is_empty() {
        return report(
            &"nothing to change: pass --summary, --description, --assignee or --set key=value",
            ExitCode::ConfirmationRequired,
        );
    }

    let body = serde_json::Value::Object(body);
    let keys: Vec<String> = resolved.iter().map(|(_, key)| key.clone()).collect();

    // A bulk change is one request to one organisation. Keys resolve per
    // profile, so a list can straddle two of them, and that list has to go the
    // slow way round.
    let bulk = keys.len() > 1 && one_org;

    // What --dry-run prints has to be what would actually be sent, and the two
    // paths do not send the same shape.
    let request = if bulk {
        serde_json::json!({ "issues": keys, "values": body })
    } else {
        body.clone()
    };
    let intent = Intent {
        action: &format!("update {}", keys.join(", ")),
        targets: &keys,
        body: &request,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    if bulk {
        let Some((client, _)) = resolved.first() else {
            return ExitCode::Success;
        };
        return bulk_update(client, &keys, &body, no_wait, session).await;
    }

    // One issue, or several that no single request can cover. Stopping at the
    // first failure: a run that carried on would leave the caller to work out
    // which issues it got to before it stopped.
    let mut done = 0_u64;
    for (client, key) in &resolved {
        match client.update_issue(key, &body).await {
            Ok(issue) => {
                done += 1;
                emit(&text::issue_selected(
                    &issue,
                    &["status".to_owned(), "assignee".to_owned()],
                ));
            }
            Err(error) => {
                // The tally first: how far it got is the part that decides what
                // the caller has to do next.
                if keys.len() > 1 {
                    emit(&render::bulk::changed(
                        done,
                        keys.len() as u64,
                        &session.render,
                    ));
                }
                return write_failed(&error, crate::state::cache::queue_of(key));
            }
        }
    }

    if keys.len() > 1 {
        emit(&render::bulk::changed(
            done,
            keys.len() as u64,
            &session.render,
        ));
    }
    ExitCode::Success
}

/// How long to wait for Tracker to finish a bulk change before saying so.
///
/// Long enough that an ordinary change is simply done when the command returns,
/// and short enough that a caller is not held indefinitely by work that is
/// Tracker's to finish either way. Past it the id is the answer.
const BULK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Every issue in one request, and the answer polled until it is one.
///
/// Tracker validates the whole list before it writes anything: an unknown key
/// is a refusal naming it, rather than half the change applied and an error.
async fn bulk_update(
    client: &crate::api::Client,
    keys: &[String],
    values: &serde_json::Value,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    let started = match client.bulk_update(keys, values).await {
        Ok(change) => change,
        Err(error) => {
            let code = error.exit_code();
            return report(&error, code);
        }
    };

    awaited(client, started, no_wait, session).await
}

/// Poll a bulk change to its end, and report it.
///
/// Shared by every command that can start one: what a caller is owed after
/// `_update`, `_transition` and `_move` is the same tally and the same id.
async fn awaited(
    client: &crate::api::Client,
    started: crate::api::BulkChange,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    if no_wait {
        // Accepted, which is what was asked for and all that is being claimed.
        emit(&render::bulk::change(&started, &session.render));
        return ExitCode::Success;
    }

    let mut change = started;
    let deadline = std::time::Instant::now() + BULK_WAIT;
    while !change.finished() {
        if std::time::Instant::now() >= deadline {
            emit(&render::bulk::change(&change, &session.render));
            return report(
                &format!(
                    "Tracker is still working on it; ask again with `ytcli bulk status {}`",
                    change.id
                ),
                ExitCode::Failure,
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        match client.bulk_change(&change.id).await {
            Ok(next) => change = next,
            Err(error) => {
                let code = error.exit_code();
                return report(&error, code);
            }
        }
    }

    finished(client, &change, session).await
}

/// Report a bulk change that Tracker has finished with.
///
/// The per-issue listing costs a request, so it is only asked for when the
/// counts leave something unexplained. A change where everything worked is one
/// line, which is the whole point.
async fn finished(
    client: &crate::api::Client,
    change: &crate::api::BulkChange,
    session: &Session,
) -> ExitCode {
    emit(&render::bulk::change(change, &session.render));

    if change.succeeded() {
        return ExitCode::Success;
    }

    match client.bulk_change_issues(&change.id).await {
        Ok(outcomes) => emit(&render::bulk::failures(&outcomes, &session.render)),
        Err(error) => {
            // The change itself was reported; failing to explain it further is
            // not a reason to lose the part that was already answered.
            let mut err = anstream::stderr();
            let _ = writeln!(err, "could not read which issues failed: {error}");
        }
    }
    ExitCode::ApiRejected
}

/// With no transition named, list what is available.
///
/// That is the common case for a caller who does not know the workflow, and it
/// is a read: listing must not require the write gate.
async fn transitions_of(target: &str, session: &Session) -> ExitCode {
    let (client, key) = match session.client_for(target).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    match client.transitions(&key).await {
        Ok(transitions) => {
            let rendered = match session.render.format {
                Format::Text => Ok(text::transitions(&key, &transitions)),
                Format::JsonRaw => machine(&transitions, Format::Json),
                other => machine(&transitions, other),
            };
            finish(rendered)
        }
        Err(error) => {
            let code = error.exit_code();
            report(&error, code)
        }
    }
}

/// Move issues through one workflow transition.
///
/// Unlike a move, this is reversible in kind — a workflow that got somewhere
/// can usually get back — so a list of keys is gated the ordinary way: `--yes`
/// for more than one, nothing for a single issue.
pub(super) async fn transition_cmd(
    targets: &[String],
    to: Option<&str>,
    resolution: Option<&str>,
    set: &[String],
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    // One command, two shapes. `transition PROJ-1 close` reads naturally and is
    // what the documentation has always shown; a list of keys leaves no
    // unambiguous place for the transition, so it is named with --to.
    let (targets, transition) = match (to, targets) {
        (Some(to), keys) => (keys, Some(to.to_owned())),
        (None, [key]) => (std::slice::from_ref(key), None),
        (None, [key, id]) => (std::slice::from_ref(key), Some(id.clone())),
        (None, _) => {
            return report(
                &"naming several issues needs --to TRANSITION: ytcli issue transition A-1 A-2 --to close --yes",
                ExitCode::ConfirmationRequired,
            );
        }
    };

    let Some(transition) = transition else {
        return match targets.first() {
            Some(target) => transitions_of(target, session).await,
            None => ExitCode::Success,
        };
    };

    // A transition can require fields, and a workflow that closes an issue
    // almost always requires a resolution. Without these the command could not
    // reach half the statuses in an ordinary queue.
    let assignments = match assignments_of(set) {
        Ok(assignments) => assignments,
        Err(code) => return code,
    };

    let (resolved, one_org) = match resolve_all(targets, session).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let Some((first, _)) = resolved.first() else {
        return ExitCode::Success;
    };
    if !one_org && assignments.iter().any(|(_, value)| mentions_me(value)) {
        return me_in_two_organisations();
    }

    let mut fields = serde_json::Map::new();
    if let Some(resolution) = resolution {
        fields.insert("resolution".to_owned(), serde_json::json!(resolution));
    }
    let mut me = Me::new(first, queues_of(&resolved));
    if let Err(code) = insert_assignments(assignments, &mut me, &mut fields).await {
        return code;
    }
    let body = serde_json::Value::Object(fields);
    let keys: Vec<String> = resolved.iter().map(|(_, key)| key.clone()).collect();
    let bulk = keys.len() > 1 && one_org;

    // What --dry-run prints has to be what would actually be sent, and the two
    // paths do not send the same shape.
    let request = if bulk {
        serde_json::json!({ "issues": keys, "transition": transition, "values": body })
    } else {
        body.clone()
    };
    let intent = Intent {
        action: &format!("move {} through `{transition}`", keys.join(", ")),
        targets: &keys,
        body: &request,
        always_confirm: false,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    if bulk {
        let Some((client, _)) = resolved.first() else {
            return ExitCode::Success;
        };
        return bulk_transition(client, &keys, &transition, &body, no_wait, session).await;
    }

    let mut done = 0_u64;
    for (client, key) in &resolved {
        match transition_once(client, key, &transition, &body).await {
            Ok(used) => {
                done += 1;
                emit(&format!("{key} {used}\n"));
            }
            Err(error) => {
                let code = error.exit_code();
                if keys.len() > 1 {
                    emit(&render::bulk::changed(
                        done,
                        keys.len() as u64,
                        &session.render,
                    ));
                }
                // Two different failures, two different hints: Tracker either
                // wanted fields it did not get, or does not have this
                // transition at all from where the issue stands.
                return if matches!(error, crate::api::error::ApiError::NotFound(_)) {
                    no_such_transition(&error, code)
                } else {
                    rejected_for_fields(&error, &body, code)
                };
            }
        }
    }

    if keys.len() > 1 {
        emit(&render::bulk::changed(
            done,
            keys.len() as u64,
            &session.render,
        ));
    }
    ExitCode::Success
}

/// One workflow step for every issue in the list, in one request.
async fn bulk_transition(
    client: &crate::api::Client,
    keys: &[String],
    transition: &str,
    body: &serde_json::Value,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    let mut outcome = client.bulk_transition(keys, transition, body).await;
    // The same second chance the single-issue path gets, resolved once against
    // the first key: every issue in a bulk change takes the same step, so there
    // is one id to find.
    if outcome.is_err()
        && let Some(first) = keys.first()
        && let Some(found) = named_transition(client, first, transition).await
    {
        outcome = client.bulk_transition(keys, &found, body).await;
    }

    match outcome {
        Ok(started) => awaited(client, started, no_wait, session).await,
        Err(error) => {
            let code = error.exit_code();
            no_such_transition(&error, code)
        }
    }
}

/// Perform a transition, taking either a transition id or a target status.
///
/// Transition ids are defined per workflow — `close`, `closed` and
/// `close_issue` are all real — while a status key is the same everywhere and
/// is what a caller reading `status_key` already has. The direct attempt is
/// made first, so the ordinary path is still one request; only after it fails
/// is Tracker asked what this issue's workflow offers.
///
/// Returns the id that actually worked, which is what gets printed: a caller
/// who asked by status should be told the id, so the next call can skip the
/// second request.
async fn transition_once(
    client: &crate::api::Client,
    key: &str,
    wanted: &str,
    body: &serde_json::Value,
) -> Result<String, crate::api::error::ApiError> {
    let first = match client.execute_transition(key, wanted, body).await {
        Ok(()) => return Ok(wanted.to_owned()),
        Err(error) => error,
    };

    let Some(found) = named_transition(client, key, wanted).await else {
        return Err(first);
    };
    client.execute_transition(key, &found, body).await?;
    Ok(found)
}

/// The id of the transition a caller meant, when what they gave was not one.
///
/// `None` when nothing matches, and also when the match is the string that was
/// already tried: repeating a request that just failed would turn one refusal
/// into two and change nothing.
async fn named_transition(client: &crate::api::Client, key: &str, wanted: &str) -> Option<String> {
    let transitions = client.transitions(key).await.ok()?;
    let same = |value: Option<&str>| value.is_some_and(|value| value.eq_ignore_ascii_case(wanted));

    let found = transitions.iter().find(|transition| {
        same(Some(&transition.id))
            || same(transition.to_key.as_deref())
            || same(transition.to.as_deref())
            || same(Some(&transition.name))
    })?;

    (found.id != wanted).then(|| found.id.clone())
}

/// Report a transition Tracker would not take, and say where the ids come from.
///
/// The list is a request away and the command that prints it is one word, so
/// the hint names it rather than spending a request to inline it into an error.
fn no_such_transition(error: &crate::api::error::ApiError, code: ExitCode) -> ExitCode {
    let outcome = report(error, code);
    let mut err = anstream::stderr();
    let _ = writeln!(
        err,
        "`ytcli issue transition KEY` lists the transitions available from the status an issue \
         is in; ids are defined per workflow, so a status key is only accepted when this \
         workflow has a transition that reaches it"
    );
    outcome
}

/// Report a refused transition, and say how to supply what it wanted.
///
/// Tracker names the fields it wanted, in the organisation's own language and by
/// their display names — which are not what `--set` takes. Its sentence is
/// passed through as written, and what is added after it is the part it cannot
/// know: how to supply them here.
fn rejected_for_fields(
    error: &crate::api::error::ApiError,
    body: &serde_json::Value,
    code: ExitCode,
) -> ExitCode {
    let wants_fields = body.as_object().is_some_and(serde_json::Map::is_empty)
        && matches!(error, crate::api::error::ApiError::Rejected { .. });
    let outcome = report(error, code);

    if wants_fields {
        let mut err = anstream::stderr();
        let _ = writeln!(
            err,
            "this transition wants fields: pass them with --resolution or --set key=value \
             (`ytcli dict list --kind resolutions` names the resolutions)"
        );
    }
    outcome
}

/// Send issues to another queue.
///
/// Gated with `always_confirm` rather than the ordinary write gate: the key
/// changes, every reference to the old one is left pointing at a redirect, and
/// no request puts it back. That is irreversible in kind, like claiming a queue
/// key, not merely at scale — so a single issue asks for `--yes` too, and a list
/// of them asks once for all of them after printing every key it will change.
pub(super) async fn move_issues(
    targets: &[String],
    queue: &str,
    keep_fields: bool,
    initial_status: bool,
    no_wait: bool,
    session: &Session,
) -> ExitCode {
    let (resolved, one_org) = match resolve_all(targets, session).await {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let keys: Vec<String> = resolved.iter().map(|(_, key)| key.clone()).collect();
    let bulk = keys.len() > 1 && one_org;

    let mut request = serde_json::json!({
        "queue": queue,
        "moveAllFields": keep_fields,
        "initialStatus": initial_status,
    });
    if bulk && let Some(object) = request.as_object_mut() {
        object.insert("issues".to_owned(), serde_json::json!(keys));
    }
    let intent = Intent {
        action: &format!("move {} to {queue}, changing the key", keys.join(", ")),
        targets: &keys,
        body: &request,
        always_confirm: true,
    };
    if let Gate::Stop(code) = check(&intent, session) {
        return code;
    }

    if bulk {
        let Some((client, _)) = resolved.first() else {
            return ExitCode::Success;
        };
        return match client
            .bulk_move(&keys, queue, keep_fields, initial_status)
            .await
        {
            Ok(started) => awaited(client, started, no_wait, session).await,
            Err(error) => {
                let code = error.exit_code();
                report(&error, code)
            }
        };
    }

    let mut done = 0_u64;
    for (client, key) in &resolved {
        match client
            .move_issue(key, queue, keep_fields, initial_status)
            .await
        {
            Ok(issue) => {
                done += 1;
                // The new key is the whole result: nothing else the caller holds
                // still addresses this issue.
                emit(&format!("{key} → {}\n", issue.key));
            }
            Err(error) => {
                let code = error.exit_code();
                if keys.len() > 1 {
                    emit(&render::bulk::changed(
                        done,
                        keys.len() as u64,
                        &session.render,
                    ));
                }
                return report(&error, code);
            }
        }
    }

    if keys.len() > 1 {
        emit(&render::bulk::changed(
            done,
            keys.len() as u64,
            &session.render,
        ));
    }
    ExitCode::Success
}
