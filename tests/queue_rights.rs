//! `queue grant` and `queue revoke`, and what `queue access` says about the
//! team.
//!
//! The promises: one request names exactly the people and rights asked for,
//! the write is announced and `--dry-run` sends nothing, and a team member who
//! holds no right is pointed out rather than left looking let in.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use predicates::prelude::*;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

mod harness;
use harness::{Harness, fixture};

fn permissions_changed() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({ "version": 4 }))
}

#[tokio::test]
async fn grant_adds_every_person_to_every_right_in_one_request() {
    let harness = Harness::new().await;
    Mock::given(method("PATCH"))
        .and(path("/v3/queues/PROJ/permissions"))
        .and(body_json(serde_json::json!({
            "create": {"users": {"add": ["anna", "ivan"]}},
            "write": {"users": {"add": ["anna", "ivan"]}},
        })))
        .respond_with(permissions_changed())
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&[
            "queue",
            "grant",
            "PROJ",
            "--user",
            "anna",
            "--user",
            "ivan",
            "--access",
            "create,write",
        ])
        .assert()
        .success()
        .stdout("granted create, write in PROJ to anna, ivan\n")
        .stderr(predicate::str::contains("→ profile=test org=12345"));
}

/// Group ids go as the numbers Tracker's examples use, and a revoke removes.
#[tokio::test]
async fn revoke_removes_a_group_by_its_numeric_id() {
    let harness = Harness::new().await;
    Mock::given(method("PATCH"))
        .and(path("/v3/queues/PROJ/permissions"))
        .and(body_json(serde_json::json!({
            "write": {"groups": {"remove": [42]}},
        })))
        .respond_with(permissions_changed())
        .expect(1)
        .mount(&harness.server)
        .await;

    harness
        .run(&[
            "queue", "revoke", "PROJ", "--group", "42", "--access", "write",
        ])
        .assert()
        .success()
        .stdout("revoked write in PROJ from group 42\n");
}

#[tokio::test]
async fn a_dry_run_grant_sends_nothing() {
    let harness = Harness::new().await;

    harness
        .run(&[
            "queue",
            "grant",
            "PROJ",
            "--user",
            "anna",
            "--access",
            "read",
            "--dry-run",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("grant read in queue PROJ to anna"));
    assert!(
        harness
            .server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

/// Whom and which rights are both required, and an unknown right is a usage
/// error rather than a request Tracker has to refuse.
#[tokio::test]
async fn whom_and_which_rights_are_required() {
    let harness = Harness::new().await;

    for args in [
        vec!["queue", "grant", "PROJ", "--access", "write"],
        vec!["queue", "grant", "PROJ", "--user", "anna"],
        vec![
            "queue", "grant", "PROJ", "--user", "anna", "--access", "admin",
        ],
    ] {
        harness.run(&args).assert().code(2);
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

/// A queue whose rights name people only, and whose team has one person
/// those rights do not.
async fn queue_with_a_team(harness: &Harness, group: bool) {
    let mut permissions = serde_json::json!({
        "create": {"users": [{"id": "1", "display": "Ada Lovelace"}],
                   "roles": [{"id": "queue-lead", "display": "Queue owner"}]},
        "write": {"users": [{"id": "1", "display": "Ada Lovelace"}]}
    });
    if group {
        permissions["read"] = serde_json::json!({
            "groups": [{"id": "42", "display": "Everyone"}]
        });
    }
    let access = serde_json::json!({
        "create": {"users": [{"id": "1", "display": "Ada Lovelace"}]},
        "read": {"users": [{"id": "1", "display": "Ada Lovelace"}]},
        "write": {"users": [{"id": "1", "display": "Ada Lovelace"}]}
    });
    for (route, body) in [
        ("/v3/queues/PROJ/permissions", permissions),
        ("/v3/queues/PROJ/access", access),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&harness.server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v3/queues/PROJ"))
        .and(query_param("expand", "team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "key": "PROJ",
            "teamUsers": [
                {"id": "1", "display": "Ada Lovelace"},
                {"id": "2", "display": "Grace Hopper"}
            ]
        })))
        .mount(&harness.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v3/myself"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("user.json")))
        .mount(&harness.server)
        .await;
}

/// The team grants nothing, so a member in no right is named, with the
/// command that lets them in.
#[tokio::test]
async fn a_team_member_without_access_is_pointed_out() {
    let harness = Harness::new().await;
    queue_with_a_team(&harness, false).await;

    let output = harness.run(&["queue", "access", "PROJ"]).assert().success();
    let stdout = String::from_utf8(output.get_output().stdout.clone()).expect("utf-8");
    assert!(
        stdout.contains(
            "on the team with no access: Grace Hopper (the team grants nothing; \
             `ytcli queue grant PROJ --user LOGIN --access create,write`)"
        ),
        "{stdout}"
    );
    assert!(!stdout.contains("no access: Ada"), "{stdout}");

    let output = harness
        .run(&["queue", "access", "PROJ", "--format", "json"])
        .assert()
        .success();
    let access: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert_eq!(access["team_without_access"][0]["display"], "Grace Hopper");
}

/// A group may hold a right for people the resolved list does not spell out,
/// so with a group in play nobody is called locked out.
#[tokio::test]
async fn with_a_group_holding_a_right_nobody_is_called_locked_out() {
    let harness = Harness::new().await;
    queue_with_a_team(&harness, true).await;

    harness
        .run(&["queue", "access", "PROJ"])
        .assert()
        .success()
        .stdout(predicate::str::contains("on the team with no access").not());
}
