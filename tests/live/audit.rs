use std::collections::BTreeSet;

use ytcli::api::Client;

use crate::common::{a_queue, client, keys, setting};

/// Every fixture in the repository, against what Tracker actually returns.
///
/// The fixtures were written from the shapes an upstream client documents, not
/// recorded from the API, and the mocked suite is only as true as they are. So
/// this asks the real thing once per endpoint and checks that every key a
/// fixture claims still exists in the answer — the direction that matters, since
/// a field Tracker has added is nothing to us and a field it has removed is a
/// renderer reading `None` forever.
///
/// It reports what it could not check rather than passing quietly: an
/// organisation with no boards leaves the board fixtures unverified, and that is
/// a fact about the run, not a success.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn every_fixture_still_has_the_shape_tracker_answers_with() {
    let client = client();
    let queue = a_queue(&client).await;
    let me = client.myself().await.expect("myself");

    // Every issue in the queue, not one of them: Tracker omits a field that is
    // unset, so a single bare issue would look like a payload that had lost
    // `assignee` and `description` rather than one that never had them.
    let found = client
        .search(&format!("Queue: {queue}"), 1, 25)
        .await
        .map(|page| page.items)
        .unwrap_or_default();
    let issue = found.first().map(|issue| issue.key.clone());
    let mut issue_keys: BTreeSet<String> = BTreeSet::new();
    for one in &found {
        if let Ok((_, raw)) = client.issue(&one.key).await {
            issue_keys.extend(keys(&raw));
        }
    }
    let board = client
        .boards()
        .await
        .ok()
        .and_then(|boards| boards.into_iter().next())
        .map(|board| board.id);

    // (fixture, path) — the fixture is a listing when the payload is an array,
    // and its first element is what carries the keys.
    let mut pairs: Vec<(&str, String)> = vec![
        ("queues.json", "/v3/queues".to_owned()),
        ("queue.json", format!("/v3/queues/{queue}")),
        ("queue_fields.json", format!("/v3/queues/{queue}/fields")),
        (
            "queue_versions.json",
            format!("/v3/queues/{queue}/versions"),
        ),
        (
            "queue_local_fields.json",
            format!("/v3/queues/{queue}/localFields"),
        ),
        ("components.json", "/v3/components".to_owned()),
        ("fields.json", "/v3/fields".to_owned()),
        ("linktypes.json", "/v3/linktypes".to_owned()),
        ("issuetypes.json", "/v3/issuetypes".to_owned()),
        ("priorities.json", "/v3/priorities".to_owned()),
        ("statuses.json", "/v3/statuses".to_owned()),
        ("resolutions.json", "/v3/resolutions".to_owned()),
        ("issue_templates.json", "/v3/issueTemplates".to_owned()),
        ("users.json", "/v3/users?perPage=1".to_owned()),
        ("user.json", format!("/v3/users/{}", me.id)),
        ("all_sprints.json", "/v3/sprints".to_owned()),
        ("boards.json", "/v3/boards".to_owned()),
    ];
    if let Some(key) = &issue {
        pairs.extend([
            ("issue_links.json", format!("/v3/issues/{key}/links")),
            ("issue_comments.json", format!("/v3/issues/{key}/comments")),
            ("changelog.json", format!("/v3/issues/{key}/changelog")),
            (
                "issue_remotelinks.json",
                format!("/v3/issues/{key}/remotelinks"),
            ),
        ]);
    }
    if let Some(id) = &board {
        pairs.push(("board.json", format!("/v3/boards/{id}")));
    }

    let (mut unchecked, mut drift) = (Vec::new(), Vec::new());

    // The issue payload, against every issue in the queue at once: Tracker omits
    // a field that is unset, so one bare issue would look like a payload that
    // had lost `assignee` rather than one that never had it.
    if issue_keys.is_empty() {
        unchecked.push("no issue in the queue: issue.json".to_owned());
    } else if let Some(missing) = fixture_gap("issue.json", &issue_keys) {
        unchecked.push(format!(
            "issue.json claims {missing:?}, which no issue in {queue} sets — \
             unset fields are omitted, so this proves nothing either way"
        ));
    }

    for (fixture, path) in pairs {
        match compare(&client, fixture, &path).await {
            Verdict::Same => {}
            Verdict::Drifted(missing) => {
                drift.push(format!(
                    "{fixture} claims {missing:?}, which {path} no longer returns"
                ));
            }
            Verdict::Unchecked(why) => unchecked.push(format!("{fixture}: {path} {why}")),
        }
    }

    for line in &unchecked {
        println!("unchecked — {line}");
    }
    assert!(
        drift.is_empty(),
        "fixtures have drifted:\n{}",
        drift.join("\n")
    );
}

/// What one endpoint had to say about one fixture.
pub(crate) enum Verdict {
    Same,
    Drifted(Vec<String>),
    Unchecked(&'static str),
}

/// Ask Tracker for `path` and check the fixture's keys against the answer.
pub(crate) async fn compare(client: &Client, fixture: &str, path: &str) -> Verdict {
    let Ok(live) = client.probe_get(path).await else {
        return Verdict::Unchecked("could not be read");
    };
    let Some(live) = first_object(&live) else {
        return Verdict::Unchecked("answered with nothing to compare");
    };
    let recorded = fixture_value(fixture);
    let Some(recorded) = first_object(&recorded) else {
        return Verdict::Unchecked("has a fixture with nothing to compare");
    };

    match fixture_gap_between(recorded, &keys(live)) {
        Some(missing) => Verdict::Drifted(missing),
        None => Verdict::Same,
    }
}

/// The keys a fixture claims that `live` does not have.
pub(crate) fn fixture_gap(fixture: &str, live: &BTreeSet<String>) -> Option<Vec<String>> {
    let recorded = fixture_value(fixture);
    fixture_gap_between(first_object(&recorded)?, live)
}

pub(crate) fn fixture_gap_between(
    recorded: &serde_json::Value,
    live: &BTreeSet<String>,
) -> Option<Vec<String>> {
    let missing: Vec<String> = keys(recorded)
        .difference(live)
        // A custom field is named after the field's id, so a fixture's invented
        // one is never going to appear in somebody else's organisation.
        .filter(|key| !key.contains("--"))
        .cloned()
        .collect();
    (!missing.is_empty()).then_some(missing)
}

/// A fixture, as JSON.
pub(crate) fn fixture_value(name: &str) -> serde_json::Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let text = std::fs::read_to_string(&path).expect("fixture readable");
    serde_json::from_str(&text).expect("fixture is valid json")
}

/// The object a payload carries: itself, or the first element of a listing.
pub(crate) fn first_object(value: &serde_json::Value) -> Option<&serde_json::Value> {
    match value {
        serde_json::Value::Array(items) => items.first(),
        object @ serde_json::Value::Object(_) => Some(object),
        _ => None,
    }
}

/// The subresource payloads, which only exist once something has written one.
///
/// `issue_links.json` and the checklist, worklog and attachment shapes are the
/// fixtures no read-only audit can reach: an organisation with no links answers
/// `[]`, and an empty array agrees with every fixture ever written. So this
/// makes one of each in the test queue and looks at what comes back.
///
/// Everything it creates stays, like everything else here — Tracker has no
/// delete for an issue — but the link, the worklog and the checklist item are
/// taken off again, since those it can undo.
#[tokio::test]
#[ignore = "creates real issues; needs YTCLI_TEST_QUEUE"]
async fn the_subresources_have_the_shape_their_fixtures_claim() {
    let Some(queue) = setting("YTCLI_TEST_QUEUE") else {
        return;
    };
    let client = client();

    let mut made = Vec::new();
    for summary in [
        "ytcli live test — subresource shapes, one",
        "ytcli live test — subresource shapes, two",
    ] {
        made.push(
            client
                .create_issue(&serde_json::json!({"queue": queue, "summary": summary}))
                .await
                .expect("create")
                .key,
        );
    }
    let (Some(key), Some(other)) = (made.first(), made.get(1)) else {
        panic!("two issues were created and fewer than two came back");
    };

    client
        .add_link(key, "relates", other)
        .await
        .expect("add link");
    client
        .add_worklog(
            key,
            // `start` is required, which the fixtures never said: a worklog is
            // when the work happened, not when it was recorded.
            &serde_json::json!({
                "duration": "PT1M",
                "start": jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S%.3f%z").to_string(),
                "comment": "ytcli live test",
            }),
        )
        .await
        .expect("add worklog");
    client
        .add_checklist_item(key, &serde_json::json!({"text": "ytcli live test"}))
        .await
        .expect("add checklist item");

    // Each payload against the keys we believe it has. `issue_links.json` is a
    // recorded fixture; the other two are only ever seen through our parsers,
    // so what is asserted is what those parsers read.
    let links = client
        .probe_get(&format!("/v3/issues/{key}/links"))
        .await
        .expect("links");
    let live = first_object(&links).map(keys).unwrap_or_default();
    assert!(!live.is_empty(), "a link was added and none came back");
    assert_eq!(
        fixture_gap("issue_links.json", &live),
        None,
        "issue_links.json claims keys the real payload does not have"
    );

    for (path, required) in [
        (
            format!("/v3/issues/{key}/worklog"),
            ["id", "issue", "duration", "createdBy", "createdAt"].as_slice(),
        ),
        (
            format!("/v3/issues/{key}/checklistItems"),
            ["id", "text", "checked"].as_slice(),
        ),
    ] {
        let payload = client.probe_get(&path).await.expect("subresource");
        let live = first_object(&payload).map(keys).unwrap_or_default();
        assert!(!live.is_empty(), "{path} answered with nothing");
        for field in required {
            assert!(
                live.contains(*field),
                "{path} no longer carries `{field}`: {live:?}"
            );
        }
    }

    // Put back what can be put back.
    if let Ok(links) = client.issue_links(key).await {
        for link in links {
            let _ = client.delete_link(key, &link.id).await;
        }
    }
}

/// The seven fixtures no read-only audit can reach, made reachable.
///
/// `queue_fields`, `queue_versions`, `queue_local_fields`, `components`,
/// `issue_templates`, `all_sprints` and `issue_remotelinks` all describe things
/// an organisation does not have until somebody makes one, and an empty array
/// agrees with every fixture ever written (#78). So this makes one of each and
/// then looks at what came back — the pattern that already settled
/// `issue_links.json`.
///
/// Queue administration has no delete worth the name, so this is opt-in twice
/// over like every other write here, and it creates nothing it can already see:
/// run it again and it checks rather than accumulates.
///
/// Not every organisation can reach all of it. A remote link needs an external
/// application registered in the organisation, and templates have no documented
/// write at all; those report what they could not do instead of failing, which
/// is the same contract the audit itself has.
#[tokio::test]
#[ignore = "creates queue versions, components, fields, boards and sprints; needs YTCLI_TEST_QUEUE"]
async fn one_of_everything_the_fixture_audit_cannot_otherwise_reach() {
    let Some(queue) = setting("YTCLI_TEST_QUEUE") else {
        return;
    };
    let client = client();
    let mut unreached: Vec<String> = Vec::new();

    queue_administration(&client, &queue, &mut unreached).await;
    one_sprint(&client, &mut unreached).await;
    one_remote_link(&client, &queue, &mut unreached).await;

    // `POST /v3/issueTemplates` is not in the API reference, but it exists and
    // it validates: `fieldTemplates` is an object of field to value, and both
    // an empty one and the array form the reference's other endpoints use are
    // refused.
    provide(
        &client,
        "issue_templates.json",
        "/v3/issueTemplates",
        "/v3/issueTemplates",
        &serde_json::json!({
            "name": "ytcli fixture audit",
            "queue": queue,
            "fieldTemplates": {"summary": "created by the live suite"},
        }),
        None,
        &mut unreached,
    )
    .await;

    // The endpoint that answered `[]` in two organisations at once is the
    // queue's *required* fields, which is why having fields at all did not fill
    // it. It takes a bare array of field ids — not an object with a `fields`
    // key, which is refused — and `assignee` is a field every queue has.
    let fields = format!("/v3/queues/{queue}/fields");
    if empty(&client, &fields).await
        && let Err(error) = client
            .probe_patch(&fields, &serde_json::json!(["assignee"]))
            .await
    {
        unreached.push(format!(
            "queue_fields.json: PATCH {fields} was refused — {error}"
        ));
    }
    if empty(&client, &fields).await {
        unreached.push(format!("queue_fields.json: {fields} is still empty"));
    } else {
        check_eventually(&client, "queue_fields.json", &fields).await;
    }

    for line in &unreached {
        println!("still unreached — {line}");
    }
}

/// A version, a component and a local field in the test queue.
pub(crate) async fn queue_administration(
    client: &Client,
    queue: &str,
    unreached: &mut Vec<String>,
) {
    provide(
        client,
        "queue_versions.json",
        &format!("/v3/queues/{queue}/versions"),
        "/v3/versions",
        &serde_json::json!({
            "queue": queue,
            "name": "ytcli fixture audit",
            "description": "created by the live suite so queue_versions.json can be checked",
            "startDate": "2026-01-01",
            "dueDate": "2026-12-31",
        }),
        None,
        unreached,
    )
    .await;

    // With a lead, because the fixture has one: a component nobody owns omits
    // the key entirely, and the audit cannot tell that apart from a payload
    // that stopped carrying it.
    let me = client.myself().await.ok().and_then(|me| me.login);
    let component = serde_json::json!({
        "queue": queue,
        "name": "ytcli fixture audit",
        "description": "created by the live suite so components.json can be checked",
        "lead": me,
        "assignAuto": false,
    });

    provide(
        client,
        "components.json",
        "/v3/components",
        "/v3/components",
        &component,
        Some(("lead", "id")),
        unreached,
    )
    .await;

    // A local field needs a category, and the ids are organisation-specific.
    let category = client
        .probe_get("/v3/fields/categories")
        .await
        .ok()
        .and_then(|categories| {
            first_object(&categories)
                .and_then(|first| first.get("id"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });

    let Some(category) = category else {
        unreached.push("queue_local_fields.json: no field category to create one in".to_owned());
        return;
    };

    // With a fixed list of options, because that is the field the fixture
    // describes: a plain string field has no `optionsProvider`, and a fixture
    // checked against one would report drift that is really a difference of
    // field type.
    let field = serde_json::json!({
        "name": {"en": "ytcli fixture audit", "ru": "ytcli fixture audit"},
        "id": "ytcliFixtureAudit",
        "category": category,
        "type": "ru.yandex.startrek.core.fields.StringFieldType",
        // `options` is not a key a write may set — Tracker answers "options:
        // Incorrect data format" — it is what having an options provider makes
        // true.
        "optionsProvider": {
            "type": "FixedListOptionsProvider",
            "values": ["canary", "partial", "full"],
        },
    });

    let local_fields = format!("/v3/queues/{queue}/localFields");
    provide(
        client,
        "queue_local_fields.json",
        &local_fields,
        &local_fields,
        &field,
        Some(("optionsProvider", "key")),
        unreached,
    )
    .await;
}

/// One sprint, on a board that can hold one.
///
/// The sprints are looked at before the boards on purpose: asking for a board
/// first made one on every run, because a freshly created board does not come
/// back saying it has sprints even though it does.
pub(crate) async fn one_sprint(client: &Client, unreached: &mut Vec<String>) {
    if !empty(client, "/v3/sprints").await {
        check_eventually(client, "all_sprints.json", "/v3/sprints").await;
        return;
    }

    let Some(board) = sprint_board(client, unreached).await else {
        unreached.push("all_sprints.json: no board with sprints to put one in".to_owned());
        return;
    };

    provide(
        client,
        "all_sprints.json",
        "/v3/sprints",
        "/v3/sprints",
        &serde_json::json!({
            "name": "ytcli fixture audit",
            "board": {"id": board},
            "startDate": "2026-01-01",
            "endDate": "2026-01-14",
        }),
        None,
        unreached,
    )
    .await;
}

/// One link out of Tracker, which points at an object in an application
/// registered in this organisation.
///
/// Which applications those are is organisation-specific and not every one of
/// them accepts a link — Wiki answers 403, Messenger 500 — so this tries them
/// in turn rather than believing in any particular one.
pub(crate) async fn one_remote_link(client: &Client, queue: &str, unreached: &mut Vec<String>) {
    let issue = client
        .search(&format!("Queue: {queue}"), 1, 1)
        .await
        .ok()
        .and_then(|page| page.items.into_iter().next())
        .map(|issue| issue.key);

    let Some(key) = issue else {
        unreached.push(format!("issue_remotelinks.json: no issue in {queue}"));
        return;
    };

    let path = format!("/v3/issues/{key}/remotelinks");
    if !empty(client, &path).await {
        check_eventually(client, "issue_remotelinks.json", &path).await;
        return;
    }

    let mut refused: Vec<String> = Vec::new();
    for origin in applications(client).await {
        let sent = client
            .probe_post(
                &path,
                &serde_json::json!({
                    "relationship": "RELATES",
                    "key": "ytcli-fixture-audit",
                    "origin": origin,
                }),
            )
            .await;
        match sent {
            Ok(_) => {
                check_eventually(client, "issue_remotelinks.json", &path).await;
                return;
            }
            Err(error) => refused.push(format!("{origin} — {error}")),
        }
    }

    unreached.push(format!(
        "issue_remotelinks.json: no application in this organisation accepted a link ({})",
        refused.join("; ")
    ));
}

/// The external applications this organisation knows about, the named one
/// first when one was named.
pub(crate) async fn applications(client: &Client) -> Vec<String> {
    let named = setting("YTCLI_TEST_REMOTE_ORIGIN");
    let listed = client
        .probe_get("/v3/applications")
        .await
        .ok()
        .map(|apps| {
            apps.as_array()
                .into_iter()
                .flatten()
                .filter_map(|app| app.get("id").and_then(serde_json::Value::as_str))
                .map(ToOwned::to_owned)
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();

    named.into_iter().chain(listed).collect()
}

/// Make one of something if the endpoint has none, mend what is there if it is
/// missing the part the fixture describes, then check the fixture against what
/// comes back.
///
/// `mend` names the key the fixture needs and the field that identifies the
/// object in a URL: a component with no lead and a local field with no options
/// are both objects Tracker answers with fewer keys, and a fixture checked
/// against one reports drift that is really a difference of shape.
pub(crate) async fn provide(
    client: &Client,
    fixture: &str,
    list: &str,
    create: &str,
    body: &serde_json::Value,
    mend: Option<(&str, &str)>,
    unreached: &mut Vec<String>,
) {
    if empty(client, list).await
        && let Err(error) = client.probe_post(create, body).await
    {
        unreached.push(format!("{fixture}: POST {create} was refused — {error}"));
        return;
    }

    if let Some((needed, identifier)) = mend {
        mend_first(client, fixture, list, body, needed, identifier, unreached).await;
    }

    if empty(client, list).await {
        unreached.push(format!("{fixture}: {list} still answers with nothing"));
        return;
    }

    check_eventually(client, fixture, list).await;
}

/// Check a fixture against an endpoint that was written to a moment ago.
///
/// Listing endpoints lag behind the write that fed them: a component created
/// with a lead comes back without one, and a field given options comes back
/// without them, for a few seconds. Checking once would report that as drift,
/// which is the one thing this suite must not get wrong.
pub(crate) async fn check_eventually(client: &Client, fixture: &str, path: &str) {
    for attempt in 0..6 {
        match compare(client, fixture, path).await {
            Verdict::Same => {
                println!("checked — {fixture} against {path}");
                return;
            }
            Verdict::Drifted(_) | Verdict::Unchecked(_) if attempt < 5 => {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            verdict => return report(fixture, path, &verdict),
        }
    }
}

pub(crate) fn report(fixture: &str, path: &str, verdict: &Verdict) {
    match verdict {
        Verdict::Same => println!("checked — {fixture} against {path}"),
        Verdict::Drifted(missing) => {
            panic!("{fixture} claims {missing:?}, which {path} does not return")
        }
        Verdict::Unchecked(why) => println!("unchecked — {fixture}: {path} {why}"),
    }
}

/// Patch the object the audit reads, when it lacks a key the fixture has.
pub(crate) async fn mend_first(
    client: &Client,
    fixture: &str,
    list: &str,
    body: &serde_json::Value,
    needed: &str,
    identifier: &str,
    unreached: &mut Vec<String>,
) {
    let Ok(live) = client.probe_get(list).await else {
        return;
    };
    let Some(first) = first_object(&live) else {
        return;
    };
    if keys(first).contains(needed) {
        return;
    }
    let Some(id) = first.get(identifier).map(ToString::to_string) else {
        return;
    };

    // Tracker refuses a blind write to something versioned — 428, "specify
    // either the version parameter or If-Match" — and the version goes in the
    // query, not the body: sent as a field it answers "version: Incorrect data
    // format", which reads like the value is wrong rather than the place.
    let version = first
        .get("version")
        .map(ToString::to_string)
        .map_or_else(String::new, |version| format!("?version={version}"));

    let path = format!("{list}/{}{version}", id.trim_matches('"'));
    if let Err(error) = client.probe_patch(&path, body).await {
        unreached.push(format!(
            "{fixture}: the first one has no `{needed}` and PATCH {path} was refused — {error}"
        ));
    }
}

/// Whether an endpoint answers with nothing to compare.
pub(crate) async fn empty(client: &Client, path: &str) -> bool {
    client
        .probe_get(path)
        .await
        .ok()
        .as_ref()
        .and_then(first_object)
        .is_none()
}

/// A board that can hold a sprint: one the organisation already has, or one
/// made for the purpose.
pub(crate) async fn sprint_board(client: &Client, unreached: &mut Vec<String>) -> Option<String> {
    let existing = client.probe_get("/v3/boards").await.ok()?;
    let with_sprints = existing.as_array().into_iter().flatten().find(|board| {
        board
            .get("sprintsEnabled")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    });
    if let Some(id) = with_sprints
        .and_then(|board| board.get("id"))
        .map(ToString::to_string)
    {
        return Some(id.trim_matches('"').to_owned());
    }

    let made = client
        .probe_post(
            "/v3/liveBoards/",
            &serde_json::json!({
                "name": "ytcli fixture audit",
                "backlogAvailable": true,
                "sprintsAvailable": true,
            }),
        )
        .await;

    match made {
        Ok(board) => board
            .get("id")
            .map(ToString::to_string)
            .map(|id| id.trim_matches('"').to_owned()),
        Err(error) => {
            unreached.push(format!(
                "all_sprints.json: POST /v3/liveBoards/ was refused — {error}"
            ));
            None
        }
    }
}
