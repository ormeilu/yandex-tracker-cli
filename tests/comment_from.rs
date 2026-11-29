//! `--from` on comments: the same spelling for "text from a file" that the
//! Wiki page commands use, so the habit that works on one works on the other.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use predicates::prelude::*;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

mod harness;
use harness::{Harness, fixture};

const BODY: &str = "Line one with \"quotes\".\n\n- and a list\n";

fn body_file() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("body.md");
    std::fs::write(&file, BODY).expect("write body");
    let file = file.to_str().expect("utf-8 path").to_owned();
    (dir, file)
}

fn comment_205() -> ResponseTemplate {
    ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": 205, "text": BODY}))
}

#[tokio::test]
async fn the_bare_form_reads_the_body_from_a_file() {
    let harness = Harness::new().await;
    let (_dir, file) = body_file();
    Mock::given(method("POST"))
        .and(path("/v3/issues/PROJ-1/comments"))
        .and(body_json(serde_json::json!({ "text": BODY })))
        .respond_with(comment_205())
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "comment", "PROJ-1", "--from", &file])
        .assert()
        .success()
        .stdout("PROJ-1 comment 205\n");
}

#[tokio::test]
async fn add_reads_the_body_from_stdin_with_a_dash() {
    let harness = Harness::new().await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/PROJ-1/comments"))
        .and(body_json(serde_json::json!({ "text": BODY })))
        .respond_with(comment_205())
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "comment", "add", "PROJ-1", "--from", "-"])
        .write_stdin(BODY)
        .assert()
        .success()
        .stdout("PROJ-1 comment 205\n");
}

#[tokio::test]
async fn edit_reads_the_new_body_from_a_file() {
    let harness = Harness::new().await;
    let (_dir, file) = body_file();
    Mock::given(method("PATCH"))
        .and(path("/v3/issues/PROJ-1/comments/205"))
        .and(body_json(serde_json::json!({ "text": BODY })))
        .respond_with(comment_205())
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "comment", "edit", "PROJ-1", "205", "--from", &file])
        .assert()
        .success()
        .stdout("PROJ-1 comment 205 edited\n");
}

/// Two bodies at once is a usage error, not a precedence rule: guessing which
/// one was meant is how the wrong text gets posted.
#[tokio::test]
async fn text_and_from_together_are_refused_before_any_request() {
    let harness = Harness::new().await;
    let (_dir, file) = body_file();

    for args in [
        vec!["issue", "comment", "PROJ-1", "inline", "--from", &file],
        vec![
            "issue", "comment", "add", "PROJ-1", "inline", "--from", &file,
        ],
    ] {
        harness
            .run(&args)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("cannot be used with"));
    }
    assert!(
        harness
            .server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

#[tokio::test]
async fn a_missing_file_is_named() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "comment", "PROJ-1", "--from", "no-such-body.md"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("could not read no-such-body.md"));
}

#[tokio::test]
async fn a_wiki_comment_reads_its_text_from_a_file() {
    let harness = Harness::new().await;
    let (_dir, file) = body_file();
    Mock::given(method("GET"))
        .and(path("/v1/pages"))
        .and(query_param("slug", "users/ilubenets/runbook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("wiki_page.json")))
        .mount(&harness.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/pages/4521/comments"))
        .and(body_json(serde_json::json!({ "body": BODY })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": 7004,
            "body": BODY,
            "author": {"id": 11, "username": "ilubenets", "display_name": "Ilya Lubenets",
                       "is_dismissed": false, "affiliation": "staff"},
            "created_at": "2026-09-11T10:00:00Z",
            "is_deleted": false,
            "resolve_status": "unresolved",
            "reactions": [],
            "parent_id": null,
            "thread_id": 7004
        })))
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&[
            "wiki",
            "comment",
            "users/ilubenets/runbook",
            "--from",
            &file,
        ])
        .assert()
        .success()
        .stdout("commented on users/ilubenets/runbook: comment 7004\n");
}
