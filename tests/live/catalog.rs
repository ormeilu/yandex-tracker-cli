use std::path::Path;

use crate::common::{a_queue, client};

/// The four dictionaries, through our parser.
///
/// The claim worth checking against a real organisation is not that the request
/// succeeds but that `key` and `name` are genuinely different things: the whole
/// reason to print both is that a localised organisation answers `Ошибка` for
/// the type whose key is `bug`, and fixtures we wrote cannot prove that.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn every_dictionary_answers_with_keys() {
    let client = client();
    for kind in ytcli::api::Dictionary::ALL {
        let entries = client.dictionary(kind).await.expect("dictionary");
        assert!(!entries.is_empty(), "{} is empty", kind.label());
        for entry in &entries {
            assert!(!entry.key.is_empty(), "an entry with no key: {entry:?}");
        }
    }

    let statuses = client
        .dictionary(ytcli::api::Dictionary::Statuses)
        .await
        .expect("statuses");
    assert!(
        statuses.iter().any(|status| status.category.is_some()),
        "no status carried a category, which is the column that makes the list readable"
    );
}

/// A field key from the listing can be fetched back on its own, and says what
/// it accepts.
///
/// The claim under test is that `optionsProvider` is real and is the thing that
/// decides values: a fixture we wrote proves only that we can read our own
/// invention. A live organisation is where `assignee` genuinely answers with a
/// provider and `storyPoints` genuinely answers with none.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn a_field_says_what_it_accepts() {
    let client = client();
    let fields = client.fields().await.expect("fields");
    assert!(!fields.is_empty(), "an organisation with no fields");

    for field in fields.iter().take(5) {
        let spec = client
            .field(&field.key)
            .await
            .unwrap_or_else(|error| panic!("field {}: {error}", field.key));
        assert_eq!(spec.key, field.key);
        assert!(
            !spec.field_type.is_empty() && spec.field_type != "unknown",
            "{} has no schema type",
            field.key
        );
    }

    let constrained = client.field("assignee").await.expect("assignee");
    assert!(
        constrained.options.is_some(),
        "assignee accepts anybody? {constrained:?}"
    );
}

/// The links that leave Tracker still answer with a list.
///
/// The organisation this runs against has none, so what is under test is the
/// endpoint and the envelope, not the parsing — and saying so here is cheaper
/// than somebody later reading an empty pass as proof of more than it is.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn remote_links_answer_with_a_list() {
    let client = client();
    let queue = a_queue(&client).await;
    let page = client
        .search(&format!("Queue: {queue}"), 1, 1)
        .await
        .expect("search");
    let Some(issue) = page.items.first() else {
        return;
    };

    client
        .issue_remote_links(&issue.key)
        .await
        .expect("remote links");
}

/// Automation, including the part most tokens may not read.
///
/// The 403 on triggers is the reason this command is shaped the way it is, and
/// it is a live fact rather than one a fixture can assert: whether a queue is
/// readable at all and whether its triggers are are two different rights, and
/// this organisation answers differently for two of its own queues.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn automation_survives_a_section_it_may_not_read() {
    let client = client();
    let queue = a_queue(&client).await;

    let automation = client
        .queue_automation(&queue)
        .await
        .unwrap_or_else(|error| panic!("automation of {queue}: {error}"));

    for refusal in &automation.unreadable {
        assert!(
            !refusal.reason.is_empty(),
            "{} was refused with no reason",
            refusal.section
        );
    }
    assert!(
        automation.unreadable.len() < 3,
        "every section refused should have been an error, not an answer"
    );
}

/// The two halves of "who may do what", and why one command prints both.
///
/// No fixture can establish this: that `permissions` answers with roles and
/// `access` answers with the people those roles come out as is a claim about
/// Tracker, and the whole shape of the command rests on it. The organisation
/// this runs against refuses both halves on some of its queues and allows both
/// on others, which is also the refusal path being exercised for real.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn access_resolves_the_roles_that_permissions_only_names() {
    let client = client();
    let queues = client.queues().await.expect("queues");

    let mut refusals = 0;
    for queue in &queues {
        let Ok(access) = client.queue_access(&queue.key).await else {
            refusals += 1;
            continue;
        };

        // Roles live on the rule side only. If Tracker ever starts answering
        // `access` with roles too, the second table is claiming something it
        // cannot deliver and the `YOU` column is a guess.
        assert!(
            access.access.iter().all(|entry| entry.roles.is_empty()),
            "access answered with roles: it is not a resolved list of people"
        );
        assert!(
            access
                .permissions
                .iter()
                .any(|entry| !entry.roles.is_empty()),
            "permissions answered without a single role"
        );
        assert!(
            access.you.is_some(),
            "the token could not name its own user"
        );
        return;
    }

    // Not a pass by default: every queue refusing is a fact about the token,
    // and it is asserted rather than allowed to look like a verified answer.
    assert_eq!(
        refusals,
        queues.len(),
        "no queue answered and none was counted as refused"
    );
}

/// Two small listings that used to be unreachable.
///
/// Both answer 200 and both are empty in the organisation this runs against, so
/// what is verified is the path and the envelope. That is worth saying out
/// loud: an empty pass here is not evidence that the parsing is right.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn sprints_and_local_fields_answer_with_lists() {
    let client = client();
    let queue = a_queue(&client).await;

    client.all_sprints().await.expect("sprints");
    client
        .queue_local_fields(&queue)
        .await
        .unwrap_or_else(|error| panic!("local fields of {queue}: {error}"));
}

/// Components, which this organisation actually uses.
///
/// Worth a live test rather than a fixture alone: half of the ten it has carry
/// no lead, which is the shape a fixture we wrote would not have thought to
/// include, and the queue-scoped path has to agree with the organisation-wide
/// one about which queue each belongs to.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn components_belong_to_the_queue_they_say_they_do() {
    let client = client();
    let all = client.components(None).await.expect("components");
    let Some(queue) = all.iter().find_map(|component| component.queue.clone()) else {
        return;
    };

    let scoped = client
        .components(Some(&queue))
        .await
        .unwrap_or_else(|error| panic!("components of {queue}: {error}"));

    assert!(!scoped.is_empty(), "{queue} answered with none of its own");
    for component in &scoped {
        assert_eq!(component.queue.as_deref(), Some(queue.as_str()));
    }
}

/// The directory pages, and reports how many people it has.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn the_directory_pages_and_reports_its_size() {
    let page = client().users(1, 3).await.expect("users");
    assert!(!page.items.is_empty(), "an organisation with nobody in it");
    assert!(
        page.items.len() <= 3,
        "perPage was ignored: {} came back",
        page.items.len()
    );
    for person in &page.items {
        assert!(
            !person.login.is_empty(),
            "a person with no login: {person:?}"
        );
        assert!(!person.uid.is_empty(), "a person with no uid: {person:?}");
    }
}

/// A login taken from the directory can be fetched back by that login.
///
/// `/v3/users/{login}` and `/v3/users` are different endpoints, and this is the
/// round trip every `--assignee` depends on.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn a_login_from_the_listing_can_be_fetched_back() {
    let client = client();
    let page = client.users(1, 1).await.expect("users");
    let Some(first) = page.items.first() else {
        return;
    };

    let fetched = client.user(&first.login).await.expect("user");
    assert_eq!(fetched.login, first.login);
}

/// The organisation-wide worklog search, and the parameter that is easy to get
/// wrong: `createdBy` takes a login, and answers 422 for `me`. The CLI resolves
/// `me` before searching precisely because of this, so the belief is worth
/// checking against the real API rather than against our own mock.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn the_worklog_search_takes_a_login_and_not_me() {
    let client = client();
    let me = client.myself().await.expect("myself");
    let login = me.login.clone().unwrap_or(me.id.clone());

    // An empty result is fine: what is being checked is that the request is
    // accepted at all, and with a date range attached.
    client
        .worklog_search(Some(&login), Some("2020-01-01"), None, 5)
        .await
        .expect("worklog search by login");

    let refused = client.worklog_search(Some("me"), None, None, 5).await;
    assert!(
        refused.is_err(),
        "Tracker accepted `me` as a login; the CLI resolves it for nothing"
    );
}

/// Every query the skill teaches, sent to a real Tracker.
///
/// The stub-backed test proves the query survives the trip to the request body;
/// only this one proves the language is real. A filter name Tracker does not
/// know is a 422 naming it, which is exactly what an invented example looks
/// like — and inventing plausible syntax is the failure mode of writing
/// documentation about a language from memory.
#[tokio::test]
#[ignore = "needs real credentials"]
async fn every_query_the_skill_teaches_is_accepted() {
    let client = client();
    let queue = a_queue(&client).await;
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin/skills/ytcli/yql.md"),
    )
    .expect("yql.md");

    let queries: Vec<String> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("ytcli issue find --yql "))
        // The page is written against the queue this was developed in; any
        // organisation has a first queue, and the names being tested are the
        // filters rather than the queue.
        .map(|rest| {
            rest.trim()
                .trim_matches('\'')
                .replace("Queue: TRACKER", &format!("Queue: {queue}"))
        })
        .collect();
    assert!(queries.len() >= 10, "found {} queries", queries.len());

    let mut refused = Vec::new();
    for query in queries {
        if client.count(&query).await.is_err() {
            refused.push(query);
        }
    }

    assert!(
        refused.is_empty(),
        "Tracker refused queries the skill teaches: {refused:#?}"
    );
}
