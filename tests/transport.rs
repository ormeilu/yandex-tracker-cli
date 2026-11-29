//! What a request that got no answer says about itself.
//!
//! The promise under test is the one a caller retries on: a write that failed
//! before it was sent says it is safe to repeat, a write that failed after
//! says to look first, and a read says neither, because repeating a read
//! changes nothing. The cause underneath is named in every case.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::Read as _;
use std::net::TcpListener;

use predicates::prelude::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

mod harness;
use harness::{Harness, fixture};

/// An address nothing listens on: bound, then let go.
fn closed_port() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    drop(listener);
    format!("http://{address}")
}

/// A server that reads the first request it gets and hangs up without
/// answering: the request was sent, and nothing says whether it was acted on.
fn hangs_up_after_reading() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
        }
    });
    format!("http://{address}")
}

#[tokio::test]
async fn a_write_that_never_connected_is_safe_to_retry() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "comment", "PROJ-1", "first"])
        .env("YTCLI_BASE_URL", closed_port())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("could not connect"))
        .stderr(predicate::str::contains(
            "(POST /v3/issues/PROJ-1/comments)",
        ))
        .stderr(predicate::str::contains(
            "the request was not sent, so it is safe to retry",
        ));
}

#[tokio::test]
async fn a_write_that_got_no_answer_says_to_check_before_retrying() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "comment", "PROJ-1", "first"])
        .env("YTCLI_BASE_URL", hangs_up_after_reading())
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "transport error talking to Tracker: ",
        ))
        .stderr(predicate::str::contains(
            "(POST /v3/issues/PROJ-1/comments)",
        ))
        .stderr(predicate::str::contains(
            "may have reached Tracker: check whether the change was made before retrying",
        ))
        .stderr(predicate::str::contains("safe to retry").not());
}

/// A search is a POST too, and it must not be reported as a write that may
/// have landed.
#[tokio::test]
async fn a_search_that_got_no_answer_is_not_called_a_write() {
    let harness = Harness::new().await;

    harness
        .run(&["issue", "find", "-q", "PROJ"])
        .env("YTCLI_BASE_URL", hangs_up_after_reading())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("(POST /v3/issues/_search)"))
        .stderr(predicate::str::contains("may have reached").not())
        .stderr(predicate::str::contains("safe to retry").not());
}

/// A search only reads, so a server-side hiccup is retried like any other
/// read, although it travels as a POST.
#[tokio::test]
async fn a_search_is_retried_after_a_server_error() {
    let harness = Harness::new().await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/_search"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&harness.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/_search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture("issue_search.json"))
                .append_header("X-Total-Count", "2"),
        )
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "find", "-q", "PROJ"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shown 2 of 2"));
    assert_eq!(harness.server.received_requests().await.unwrap().len(), 2);
}

/// A write is never repeated on its own: the same 503 on a comment is
/// reported, after exactly one request.
#[tokio::test]
async fn a_write_is_not_retried_after_a_server_error() {
    let harness = Harness::new().await;
    Mock::given(method("POST"))
        .and(path("/v3/issues/PROJ-1/comments"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&harness.server)
        .await;

    harness
        .run(&["issue", "comment", "PROJ-1", "first"])
        .assert()
        .code(5);
    assert_eq!(harness.server.received_requests().await.unwrap().len(), 1);
}
