//! `issue find` and `issue count` against a stub Tracker.
//!
//! The cases that matter here are not the happy path but the honesty of the
//! output: what query the flags produce, and whether a page admits to being one.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use predicates::prelude::*;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, Request, ResponseTemplate};

mod harness;
use harness::{Harness, fixture};

/// The query Tracker was actually asked, taken off the recorded request.
async fn recorded_query(harness: &Harness) -> String {
    let requests = harness
        .server
        .received_requests()
        .await
        .expect("requests recorded");
    let last: &Request = requests.last().expect("at least one request");
    let body: serde_json::Value = serde_json::from_slice(&last.body).expect("json body");
    body["query"].as_str().expect("query present").to_owned()
}

async fn search_returns(harness: &Harness, total: &str) {
    Mock::given(method("POST"))
        .and(path("/v3/issues/_search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture("issue_search.json"))
                .append_header("X-Total-Count", total),
        )
        .mount(&harness.server)
        .await;
}

#[tokio::test]
async fn flags_compile_into_a_query_string() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    harness
        .run(&[
            "issue",
            "find",
            "-q",
            "PROJ",
            "-a",
            "ilubenets",
            "-s",
            "In Progress",
        ])
        .assert()
        .success();

    assert_eq!(
        recorded_query(&harness).await,
        r#"Queue: "PROJ" AND Assignee: "ilubenets" AND Status: "In Progress""#
    );
}

/// `me` is resolved by Tracker itself, so the convenience costs no extra call.
#[tokio::test]
async fn assignee_me_becomes_trackers_own_function() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    harness
        .run(&["issue", "find", "-q", "PROJ", "-a", "me"])
        .assert()
        .success();

    assert!(recorded_query(&harness).await.contains("Assignee: me()"));
}

#[tokio::test]
async fn yql_passes_through_untouched() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    harness
        .run(&["issue", "find", "--yql", "Queue: PROJ AND Sprint: empty()"])
        .assert()
        .success();

    assert_eq!(
        recorded_query(&harness).await,
        "Queue: PROJ AND Sprint: empty()"
    );
}

/// Silently dropping half of what was asked for would be worse than refusing.
#[tokio::test]
async fn yql_and_flag_filters_cannot_be_combined() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "find", "-q", "PROJ", "--yql", "Queue: OTHER"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

/// A caller that cannot tell a page from a complete answer eventually concludes
/// there is nothing there.
#[tokio::test]
async fn a_truncated_page_says_so_and_offers_the_next_one() {
    let harness = Harness::new().await;
    search_returns(&harness, "340").await;

    let output = harness
        .run(&["issue", "find", "-q", "PROJ", "--limit", "2"])
        .assert()
        .success();
    let stdout = String::from_utf8(output.get_output().stdout.clone()).expect("utf-8");

    assert!(stdout.contains("PROJ-1"));
    assert!(stdout.contains("In Progress"));
    assert!(stdout.contains("PROJ-4"));
    assert!(
        stdout
            .trim_end()
            .ends_with("shown 2 of 340 — next: --page 2")
    );
}

#[tokio::test]
async fn a_complete_page_does_not_offer_a_next_one() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    harness
        .run(&["issue", "find", "-q", "PROJ"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shown 2 of 2"))
        .stdout(predicate::str::contains("next:").not());
}

#[tokio::test]
async fn page_and_limit_reach_the_api() {
    let harness = Harness::new().await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/_search"))
        .and(query_param("page", "3"))
        .and(query_param("perPage", "5"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture("issue_search.json"))
                .append_header("X-Total-Count", "40"),
        )
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "find", "-q", "PROJ", "--page", "3", "--limit", "5"])
        .assert()
        .success();
}

/// Truncating past the ceiling would read exactly like a complete answer.
#[tokio::test]
async fn all_refuses_past_max_rather_than_truncating() {
    let harness = Harness::new().await;
    search_returns(&harness, "340").await;

    harness
        .run(&["issue", "find", "-q", "PROJ", "--all", "--max", "1"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("more than --max 1"));
}

#[tokio::test]
async fn count_returns_one_number() {
    let harness = Harness::new().await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/_count"))
        .and(body_json(serde_json::json!({"query": r#"Queue: "PROJ""#})))
        .respond_with(ResponseTemplate::new(200).set_body_json(42))
        .mount(&harness.server)
        .await;

    let output = harness
        .run(&["issue", "count", "-q", "PROJ"])
        .assert()
        .success();

    assert_eq!(
        String::from_utf8(output.get_output().stdout.clone()).expect("utf-8"),
        "42\n"
    );
}

/// An unfiltered search would ask for every issue in the organisation.
#[tokio::test]
async fn a_search_with_no_filter_at_all_is_refused() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "find"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no filter given"));
}

#[tokio::test]
async fn json_output_is_the_normalised_issue_list() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    let output = harness
        .run(&["issue", "find", "-q", "PROJ", "--format", "json"])
        .assert()
        .success();
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.get_output().stdout).expect("json");

    assert_eq!(parsed[0]["key"], "PROJ-1");
    assert_eq!(parsed[1]["status"], "Open");
}

/// `list` is the verb every other group uses, so `issue list` has to reach the
/// same search — and reach it identically, not as a second implementation that
/// can drift.
#[tokio::test]
async fn list_is_the_same_command_as_find() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    harness
        .run(&["issue", "list", "-q", "PROJ", "-a", "me"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shown"));

    assert_eq!(
        recorded_query(&harness).await,
        r#"Queue: "PROJ" AND Assignee: me()"#
    );
}

/// A number is what somebody reading a board has in front of them, and
/// `PROJ-` is the part they should not have to retype.
#[tokio::test]
async fn a_bare_number_is_completed_with_the_default_queue() {
    let harness = Harness::new().await;
    harness.add_profile_with_queue("pinned", "12345", "PROJ");
    Mock::given(method("GET"))
        .and(path("/v3/issues/PROJ-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("issue.json")))
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "get", "pinned/1"])
        .assert()
        .success();
}

/// Without a default queue there is nothing to complete it with, and a number
/// is not a key. Refused, rather than sent somewhere and 404ed.
#[tokio::test]
async fn a_bare_number_without_a_default_queue_is_refused() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "get", "1"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no default queue"));

    assert!(
        harness
            .server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

/// `find --fields` prints what `get --fields` prints, one issue per line, and
/// still closes with the tally. The key starts each row, so asking for it is
/// not a second copy of it.
#[tokio::test]
async fn fields_pick_what_each_row_shows() {
    let harness = Harness::new().await;
    search_returns(&harness, "2").await;

    harness
        .run(&[
            "issue",
            "find",
            "-q",
            "PROJ",
            "--fields",
            "key,status,priority",
        ])
        .assert()
        .success()
        .stdout(
            "PROJ-1  status=In Progress  priority=-\n\
             PROJ-4  status=Open  priority=-\n\
             shown 2 of 2\n",
        );
}

/// A search answers without links, and a row of `links=none` would be a
/// confident lie; the refusal names the command that has them.
#[tokio::test]
async fn links_are_refused_in_search_fields() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "find", "-q", "PROJ", "--fields", "status,links"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("issue get <KEY> --fields links"));
    assert!(
        harness
            .server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

/// `count` prints a number, so it has no rows to choose fields for.
#[tokio::test]
async fn count_takes_no_fields() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "count", "-q", "PROJ", "--fields", "status"])
        .assert()
        .code(2);
}

/// `Parent:` is not a Tracker filter, and the bare 422 says only that. The
/// refusal points at `--parent`, with the key the filter was written for.
#[tokio::test]
async fn a_parent_filter_refusal_points_at_the_flag() {
    let harness = Harness::new().await;
    for endpoint in ["/v3/issues/_search", "/v3/issues/_count"] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(422).set_body_json(serde_json::json!({
                "errors": {},
                "errorMessages": ["Фильтр parent не существует"],
                "statusCode": 422
            })))
            .mount(&harness.server)
            .await;
    }

    for verb in ["find", "count"] {
        harness
            .run(&["issue", verb, "--yql", "Parent: PROJ-1 AND Status: Open"])
            .assert()
            .code(5)
            .stderr(predicate::str::contains("Фильтр parent не существует"))
            .stderr(predicate::str::contains(
                "Tracker has no Parent filter; use `ytcli issue find --parent PROJ-1`",
            ));
    }
}

/// A refusal that is not about the parent filter is reported as it came.
#[tokio::test]
async fn other_yql_refusals_get_no_parent_hint() {
    let harness = Harness::new().await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/_search"))
        .respond_with(ResponseTemplate::new(422).set_body_json(serde_json::json!({
            "errors": {},
            "errorMessages": ["Фильтр nonsense не существует"],
            "statusCode": 422
        })))
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "find", "--yql", "Nonsense: 1"])
        .assert()
        .code(5)
        .stderr(predicate::str::contains("Parent").not());
}
