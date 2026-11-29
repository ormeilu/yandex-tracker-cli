use crate::common::{a_queue, client, setting};

/// Containment, written and read back, against a portfolio this test makes.
///
/// Entities can be deleted, unlike issues, so this cleans up after itself and
/// runs on the same opt-in as the issue write below. It is here because the
/// shape of a containment write cannot be checked any other way: a read answers
/// `parentEntity.primary` as an object, a write takes it as a string, and a
/// mock can only agree with whichever we believed on the day.
#[tokio::test]
#[ignore = "creates and deletes real entities; needs YTCLI_TEST_QUEUE"]
async fn a_project_can_be_put_in_a_portfolio_and_taken_out() {
    if setting("YTCLI_TEST_QUEUE").is_none() {
        return;
    }
    let client = client();

    let portfolio = client
        .create_entity(
            "portfolio",
            &serde_json::json!({"summary": "ytcli live test — deleted by this test"}),
        )
        .await
        .expect("create portfolio");
    let project = client
        .create_entity(
            "project",
            &serde_json::json!({"summary": "ytcli live test — deleted by this test"}),
        )
        .await
        .expect("create project");

    let placed = client
        .place_entity("project", &project.id, Some(&portfolio.id), project.version)
        .await
        .expect("place");
    assert_eq!(
        placed.parent.as_deref(),
        Some(portfolio.id.as_str()),
        "the write did not come back as the read we believe in"
    );

    let removed = client
        .place_entity("project", &project.id, None, placed.version)
        .await
        .expect("remove");
    assert!(
        removed.parent.is_none(),
        "the parent survived being cleared"
    );

    client
        .delete_entity("project", &project.id)
        .await
        .expect("delete project");
    client
        .delete_entity("portfolio", &portfolio.id)
        .await
        .expect("delete portfolio");
}

/// A queue can be copied from, which is what `queue create --like` depends on.
///
/// Reading only. Creating a queue is not something a test suite should do to
/// somebody's organisation: Tracker deletes a queue by hiding it, and the key
/// stays spent. What can be checked without writing is the half that breaks —
/// that `expand=all` still answers with issue types, workflows and resolutions
/// under the names the create endpoint takes back.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn a_queue_can_still_be_used_as_a_blueprint() {
    let client = client();
    let queue = a_queue(&client).await;

    let blueprint = client.queue_blueprint(&queue).await.expect("blueprint");
    assert!(
        blueprint.default_type.is_some(),
        "{queue} has no default type"
    );
    for config in &blueprint.issue_types {
        assert!(
            config.get("workflow").and_then(|w| w.as_str()).is_some(),
            "an issue type with no workflow id: {config}"
        );
        assert!(
            config.get("issueType").and_then(|t| t.as_str()).is_some(),
            "an issue type with no key: {config}"
        );
    }
}

/// The direction of a link, read from both ends.
///
/// One end proves nothing: an inverted mapping is perfectly self-consistent
/// when you only ever look at one side of the link, which is why `depends` was
/// rendered backwards for months with a passing test suite behind it. So this
/// writes a link whose meaning is known — the first issue depends on the second
/// — and insists that each end says the opposite thing about the other.
///
/// The link is removed afterwards; the two issues stay, as everything this
/// suite creates does.
#[tokio::test]
#[ignore = "creates real issues; needs YTCLI_TEST_QUEUE"]
async fn a_link_reads_the_same_way_from_both_ends() {
    let Some(queue) = setting("YTCLI_TEST_QUEUE") else {
        return;
    };
    let client = client();

    let make = |summary: &'static str| {
        let queue = queue.clone();
        let client = &client;
        async move {
            client
                .create_issue(&serde_json::json!({
                    "queue": queue,
                    "summary": summary,
                }))
                .await
                .expect("create")
        }
    };
    let dependent = make("ytcli live test — depends on the other").await;
    let blocker = make("ytcli live test — blocks the other").await;

    client
        .add_link(&dependent.key, "depends on", &blocker.key)
        .await
        .expect("link");

    let from_dependent = client.issue_links(&dependent.key).await.expect("links");
    let from_blocker = client.issue_links(&blocker.key).await.expect("links");

    let one = from_dependent
        .first()
        .expect("no link on the dependent end");
    let other = from_blocker.first().expect("no link on the blocking end");

    assert_eq!(
        one.kind,
        ytcli::api::models::LinkKind::Depends,
        "{} depends on {}, and its own listing says otherwise",
        dependent.key,
        blocker.key
    );
    assert_eq!(
        other.kind,
        ytcli::api::models::LinkKind::IsDependentBy,
        "{} is depended on, and its own listing says otherwise",
        blocker.key
    );

    // The id the help promises `issue link delete` can be given.
    assert!(!one.id.is_empty(), "a link with no id: {one:?}");
    client
        .delete_link(&dependent.key, &one.id)
        .await
        .expect("unlink");
}

/// The tags an issue carries, straight from the payload.
pub(crate) fn tags_of(raw: &serde_json::Value) -> Vec<String> {
    raw.get("tags")
        .and_then(serde_json::Value::as_array)
        .map(|tags| {
            tags.iter()
                .filter_map(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// What a bulk change refuses, which is the half the safety of it rests on.
///
/// Neither call writes anything: both are refusals, and that is the point.
/// Tracker requires the keys — a query is not accepted — so a bulk change
/// touches exactly what the caller named and the confirmation that names them
/// is the whole story. And a list containing one key that does not exist is
/// refused entire, rather than applied up to the bad one.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn a_bulk_change_takes_keys_and_refuses_a_list_it_cannot_do_whole() {
    let client = client();
    let queue = a_queue(&client).await;
    let page = client
        .search(&format!("Queue: {queue}"), 1, 1)
        .await
        .expect("search");
    let Some(issue) = page.items.first() else {
        return;
    };

    // A key that cannot exist beside one that does. Refused, and nothing on the
    // real one is touched — which is what the issue-at-a-time path cannot say.
    let missing = format!("{queue}-99999999");
    let error = client
        .bulk_update(
            &[issue.key.clone(), missing.clone()],
            &serde_json::json!({"tags": {"add": ["ytcli-live-should-not-happen"]}}),
        )
        .await
        .expect_err("a change naming an issue that does not exist was accepted");
    assert!(
        error.to_string().contains(&missing),
        "the refusal does not name the key it refused: {error}"
    );

    // Read from the raw payload: `tags` is not a field the compact view keeps,
    // and the question here is what Tracker holds, not what we render.
    let (_, raw) = client.issue(&issue.key).await.expect("issue");
    assert!(
        !tags_of(&raw).contains(&"ytcli-live-should-not-happen".to_owned()),
        "{}: a refused bulk change wrote a tag anyway",
        issue.key
    );
}

/// The whole round trip: one request, polled to an outcome, and a tally that
/// matches what was asked for.
///
/// The two issues stay, as everything this suite creates does; the tag it adds
/// is taken off again.
#[tokio::test]
#[ignore = "creates real issues; needs YTCLI_TEST_QUEUE"]
async fn a_bulk_change_finishes_and_counts_what_it_changed() {
    const TAG: &str = "ytcli-live-bulk";

    let Some(queue) = setting("YTCLI_TEST_QUEUE") else {
        return;
    };
    let client = client();

    let mut keys = Vec::new();
    for summary in [
        "ytcli live test — bulk change, one of two",
        "ytcli live test — bulk change, two of two",
    ] {
        let issue = client
            .create_issue(&serde_json::json!({"queue": queue, "summary": summary}))
            .await
            .expect("create");
        keys.push(issue.key);
    }

    let mut change = client
        .bulk_update(&keys, &serde_json::json!({"tags": {"add": [TAG]}}))
        .await
        .expect("bulk update");

    // Tracker answers with an operation, not a result. Waiting for it is what
    // makes an exit code mean anything.
    for _ in 0..60 {
        if change.finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        change = client.bulk_change(&change.id).await.expect("bulk status");
    }

    assert!(change.finished(), "{} never finished", change.id);
    assert_eq!(change.total, Some(keys.len() as u64), "{change:?}");
    assert_eq!(change.done, change.total, "{change:?}");
    assert!(change.succeeded(), "{change:?}");

    for key in &keys {
        let (_, raw) = client.issue(key).await.expect("issue");
        assert!(
            tags_of(&raw).iter().any(|tag| tag == TAG),
            "{key}: the change said it worked and the issue disagrees"
        );
    }

    client
        .bulk_update(&keys, &serde_json::json!({"tags": {"remove": [TAG]}}))
        .await
        .expect("undo");
}

/// What the other two bulk endpoints refuse, which is what makes a list of keys
/// safe to offer at all.
///
/// Nothing here writes. `_transition` is given a list holding one key that
/// cannot exist and refused entire — the real issue in the list keeps the status
/// it had, which is the promise a loop over the single-issue endpoint could
/// never make. `_move` is given a queue that does not exist and refused for that
/// reason alone, so the keys it names are still the keys they were.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn bulk_transition_and_move_refuse_a_list_they_cannot_do_whole() {
    let client = client();
    let queue = a_queue(&client).await;
    let page = client
        .search(&format!("Queue: {queue}"), 1, 1)
        .await
        .expect("search");
    let Some(issue) = page.items.first() else {
        return;
    };
    let before = client.issue(&issue.key).await.expect("issue").0;

    let missing = format!("{queue}-99999999");
    let refused = client
        .bulk_transition(
            &[issue.key.clone(), missing.clone()],
            "close",
            &serde_json::json!({}),
        )
        .await
        .expect_err("a transition naming an issue that does not exist was accepted");
    assert!(
        refused.to_string().contains(&missing),
        "the refusal does not name the key it refused: {refused}"
    );

    let refused = client
        .bulk_move(
            std::slice::from_ref(&issue.key),
            "NOSUCHQUEUE0",
            false,
            false,
        )
        .await
        .expect_err("a move into a queue that does not exist was accepted");
    assert!(
        refused.to_string().contains("NOSUCHQUEUE0"),
        "the refusal does not name the queue it refused: {refused}"
    );

    let after = client.issue(&issue.key).await.expect("issue").0;
    assert_eq!(
        before.status_key, after.status_key,
        "{}: a refused bulk transition moved the issue anyway",
        issue.key
    );
    assert_eq!(
        before.key, after.key,
        "a refused bulk move changed a key anyway"
    );
}

/// What `markupType` decides, asked of Tracker rather than of its reference.
///
/// The question from #77: every write this tool makes omits `markupType`, and
/// the documentation implies that field is what selects Markdown. The issue API
/// cannot answer it — the same body written three ways is stored byte-identical
/// and no field says which was used — so this asks the one endpoint that
/// renders on read. `expand=html` returns the drawn comment, and `#` disagrees
/// between the two markups: a heading in Markdown, a numbered list in wiki.
#[tokio::test]
#[ignore = "writes comments; needs YTCLI_TEST_QUEUE"]
async fn markup_type_decides_how_a_comment_is_drawn() {
    // A body the two markups disagree about, in the one place that costs a
    // reader something: `#` numbers a list in wiki markup and heads a section
    // in Markdown.
    const BODY: &str = "# one\n# two\n\n== Heading ==\n\n**md bold** !!wf bold!!\n\n1. first\n- item\n\n[md link](https://example.com) ((https://example.com wf link))\n\n`code`";

    let Some(queue) = setting("YTCLI_TEST_QUEUE") else {
        return;
    };
    let client = client();
    let issue = client
        .create_issue(&serde_json::json!({
            "queue": queue,
            "summary": "ytcli live test — what markupType decides",
        }))
        .await
        .expect("create");

    let path = format!("/v3/issues/{}/comments", issue.key);
    for body in [
        serde_json::json!({ "text": BODY }),
        serde_json::json!({ "text": BODY, "markupType": "md" }),
        serde_json::json!({ "text": BODY, "markupType": "wf" }),
    ] {
        client.probe_post(&path, &body).await.expect("comment");
    }

    let drawn = client
        .probe_get(&format!("{path}?expand=html"))
        .await
        .expect("comments as html");
    let html: Vec<String> = drawn
        .as_array()
        .expect("an array of comments")
        .iter()
        .filter_map(|comment| comment.get("textHtml").and_then(|html| html.as_str()))
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(
        html.len(),
        3,
        "expand=html returned no rendered text: {drawn}"
    );

    if let Ok(path) = std::env::var("YTCLI_CAPTURE") {
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&drawn).unwrap_or_default(),
        )
        .expect("capture");
    }

    // `#` heads a section in both modes. That is the trap #75 hit, and it is
    // not conditional on anything.
    for (mode, rendered) in ["bare", "md", "wf"].iter().zip(&html) {
        assert!(
            rendered.contains("<h1"),
            "{mode}: `#` did not draw as a heading: {rendered}"
        );
    }

    // The answer #77 exists for. A write with no markupType — which is every
    // write this tool makes — is drawn exactly as `wf` is, and `wf` is the
    // permissive mode: it honours the wiki markup *as well as* Markdown.
    assert_eq!(
        html.first(),
        html.get(2),
        "a bare write is no longer drawn the way `wf` is"
    );
    assert_ne!(
        html.first(),
        html.get(1),
        "`md` and the default now draw the same, so the default may have changed"
    );

    // What `md` gives up: the wiki spellings stop being markup and stay text.
    let md = html.get(1).map(String::as_str).unwrap_or_default();
    assert!(md.contains("== Heading =="), "md drew a wiki heading: {md}");
    assert!(md.contains("!!wf bold!!"), "md drew wiki emphasis: {md}");

    // What the default gives: both vocabularies at once.
    let bare = html.first().map(String::as_str).unwrap_or_default();
    assert!(
        bare.contains("<h1 id=\"heading\""),
        "the default stopped honouring a wiki heading: {bare}"
    );
}

/// Both link vocabularies, and the fact that they are two.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn link_types_are_not_the_names_a_write_takes() {
    let types = client().link_types().await.expect("link types");
    assert!(!types.is_empty(), "an organisation with no link types");

    for kind in &types {
        assert!(
            kind.outward.is_some() || kind.inward.is_some(),
            "{} has no wording for either direction",
            kind.id
        );
    }

    // The trap this command exists for: `depends` is a type id and is refused
    // as a relationship. If Tracker ever starts accepting it, this failing is
    // how we find out rather than by leaving the warning in place for years.
    let refused = client()
        .add_link("PROJ-0", "depends", "PROJ-0")
        .await
        .expect_err("a type id was accepted as a relationship");
    assert!(
        format!("{refused}").contains("depends"),
        "unexpected refusal: {refused}"
    );
}

/// Writing, only into a queue somebody named on purpose.
///
/// Tracker has no delete. Whatever this creates stays, so it is opt-in twice
/// over: the feature, and the variable.
#[tokio::test]
#[ignore = "creates a real issue; needs YTCLI_TEST_QUEUE"]
async fn a_created_issue_can_be_read_back_and_commented_on() {
    let Some(queue) = setting("YTCLI_TEST_QUEUE") else {
        return;
    };
    let client = client();

    let created = client
        .create_issue(&serde_json::json!({
            "queue": queue,
            "summary": "ytcli live test — safe to close",
            "description": "Created by the ytcli live suite.",
        }))
        .await
        .expect("create");

    let (fetched, _) = client.issue(&created.key).await.expect("read back");
    assert_eq!(fetched.summary, "ytcli live test — safe to close");

    client
        .add_comment(&created.key, "ytcli live test comment")
        .await
        .expect("comment");
    let comments = client.issue_comments(&created.key).await.expect("comments");
    assert!(
        comments
            .iter()
            .any(|c| c.text.contains("live test comment")),
        "the comment did not come back"
    );
}

/// The full life of an entity: created, changed, read back, deleted.
///
/// Safe to run for real because entities can be deleted — the asymmetry that
/// keeps the issue writes out of this suite — and the test cleans up after
/// itself even when the assertions in the middle fail.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn a_project_can_be_created_changed_and_deleted() {
    let client = client();
    let created = client
        .create_entity(
            "project",
            &serde_json::json!({"summary": "ytcli live test — deleted by this test"}),
        )
        .await
        .expect("create");

    let changed = client
        .update_entity(
            "project",
            &created.id,
            &serde_json::json!({"summary": "ytcli live test — renamed"}),
            created.version,
        )
        .await;

    let read_back = client.entity("project", &created.id).await;

    client
        .delete_entity("project", &created.id)
        .await
        .expect("delete");

    let changed = changed.expect("update");
    assert_eq!(changed.summary, "ytcli live test — renamed");
    assert_eq!(
        read_back.expect("read back").summary,
        "ytcli live test — renamed",
        "the rename did not survive being read through a different endpoint"
    );
}
