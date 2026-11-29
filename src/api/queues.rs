//! Queues and their settings, versions, tags, access rights and automation.

use serde_json::Value;

use crate::api::Client;
use crate::api::error::ApiError;
use crate::api::{id_of, named};

/// A queue, reduced to what a listing shows.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Queue {
    pub key: String,
    pub name: String,
    pub lead: Option<String>,
}

impl Queue {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            key: value.get("key").and_then(Value::as_str)?.to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            lead: value
                .get("lead")
                .and_then(|lead| {
                    lead.get("login")
                        .or_else(|| lead.get("display"))
                        .or_else(|| lead.get("id"))
                })
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

/// A release a queue tracks work against.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Version {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// `released`, `archived`, or `open` when it is neither.
    pub state: &'static str,
    pub due: Option<String>,
}

impl Version {
    fn parse(value: &Value) -> Option<Self> {
        let flag = |member: &str| value.get(member).and_then(Value::as_bool).unwrap_or(false);

        Some(Self {
            id: match value.get("id")? {
                Value::String(id) => id.clone(),
                other => other.to_string(),
            },
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: value
                .get("description")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(ToOwned::to_owned),
            // Archived wins over released: an archived version is out of use
            // whether or not it ever shipped.
            state: if flag("archived") {
                "archived"
            } else if flag("released") {
                "released"
            } else {
                "open"
            },
            due: value
                .get("dueDate")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

/// The parts of an existing queue a new one can be built from.
#[derive(Debug, Clone)]
pub struct Blueprint {
    pub default_type: Option<String>,
    pub default_priority: Option<String>,
    /// `issueTypesConfig` as the create endpoint takes it: keys and ids, not
    /// the expanded objects the read answers with.
    pub issue_types: Vec<Value>,
}

/// A queue with the settings that decide what an issue in it starts as.
///
/// The defaults are the point: `issue create -q PROJ` without a type or a
/// priority gets these, and nothing else says what they are.
#[derive(Debug, Clone, serde::Serialize)]
pub struct QueueSettings {
    pub key: String,
    pub name: String,
    pub lead: Option<String>,
    pub default_type: Option<String>,
    pub default_priority: Option<String>,
    pub version: Option<u64>,
}

impl QueueSettings {
    fn parse(value: &Value) -> Option<Self> {
        let named = |name: &str| {
            value
                .get(name)
                .and_then(|field| field.get("key").or_else(|| field.get("display")))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        };

        Some(Self {
            key: value.get("key").and_then(Value::as_str)?.to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            lead: value
                .get("lead")
                .and_then(|lead| {
                    lead.get("login")
                        .or_else(|| lead.get("display"))
                        .or_else(|| lead.get("id"))
                })
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            default_type: named("defaultType"),
            default_priority: named("defaultPriority"),
            version: value.get("version").and_then(Value::as_u64),
        })
    }
}

impl Permission {
    /// Every operation in the answer, in a fixed order.
    ///
    /// Tracker's own order is whatever the JSON object happened to have, and
    /// the order of these columns is a contract. `create` before `read` before
    /// the two kinds of `write` before `grant` runs from the least to the most
    /// a right lets somebody do; anything Tracker adds later lands after them
    /// rather than silently between them.
    fn parse_all(value: &Value) -> Vec<Self> {
        const ORDER: [&str; 5] = ["create", "read", "write", "writeNoAssign", "grant"];

        let Some(object) = value.as_object() else {
            return Vec::new();
        };

        let known = ORDER
            .iter()
            .filter_map(|name| object.get(*name).map(|entry| Self::parse(name, entry)));
        let rest = object
            .iter()
            .filter(|(name, entry)| !ORDER.contains(&name.as_str()) && entry.is_object())
            // `self` and `version` are the answer's own metadata, not
            // operations, and they are objects nowhere — but the filter above
            // is about names, so they are named here too.
            .filter(|(name, _)| !matches!(name.as_str(), "self" | "version"))
            .map(|(name, entry)| Self::parse(name, entry));

        known.chain(rest).collect()
    }

    fn parse(operation: &str, value: &Value) -> Self {
        let holders = |member: &str| {
            value
                .get(member)
                .and_then(Value::as_array)
                .map(|entries| entries.iter().filter_map(Holder::parse).collect())
                .unwrap_or_default()
        };
        Self {
            operation: operation.to_owned(),
            users: holders("users"),
            groups: holders("groups"),
            roles: holders("roles"),
        }
    }
}

impl Holder {
    fn parse(value: &Value) -> Option<Self> {
        let id = id_of(value)?;
        Some(Self {
            display: value
                .get("display")
                .and_then(Value::as_str)
                // A holder with no display is still a holder; the id is a worse
                // name than the display and a better one than nothing.
                .map_or_else(|| id.clone(), ToOwned::to_owned),
            id,
        })
    }
}

/// What changes issues in a queue without anybody touching them.
///
/// One answer assembled from three endpoints, because they are three halves of
/// one question: an issue whose changelog says it was updated by the Tracker
/// robot was changed by one of these.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Automation {
    pub macros: Vec<Macro>,
    pub autoactions: Vec<AutoAction>,
    pub triggers: Vec<Trigger>,
    /// The parts Tracker would not show, in its own words.
    ///
    /// Triggers need queue-owner rights and answer 403 to everybody else. Two
    /// sections out of three is a useful answer, and failing the whole command
    /// because of the third would throw them away.
    pub unreadable: Vec<Unreadable>,
}

/// Who may do what in a queue: the rules, and the people they come out as.
#[derive(Debug, Clone, serde::Serialize)]
pub struct QueueAccess {
    /// The rule per operation: named holders and roles.
    pub permissions: Vec<Permission>,
    /// The people per operation, with the roles already resolved.
    pub access: Vec<Permission>,
    /// The id of the user the token belongs to, when it could be read. What
    /// makes "who is allowed" into "am I allowed".
    pub you: Option<String>,
    /// Team members who hold no right: the team grants nothing by itself.
    pub team_without_access: Vec<Holder>,
    pub unreadable: Vec<Unreadable>,
}

/// One operation, and everybody who holds it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Permission {
    /// `create`, `read`, `write`, `writeNoAssign`, `grant`.
    pub operation: String,
    pub users: Vec<Holder>,
    /// Documented, and absent from every queue this was checked against — so
    /// parsed, printed when present, and claimed about no further than that.
    pub groups: Vec<Holder>,
    /// `queue-lead`, `assignee`, `author`, `follower`, `access`. A role is not
    /// a set of people: which issue is being touched decides who is in it.
    pub roles: Vec<Holder>,
}

/// Somebody or something that holds a right.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Holder {
    pub id: String,
    /// Tracker's own wording, in the organisation's language.
    pub display: String,
}

/// One section that could not be read, and why.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Unreadable {
    pub section: &'static str,
    pub reason: String,
}

/// A canned change somebody applies by hand from the issue page.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Macro {
    pub id: String,
    pub name: String,
    /// The comment it posts, when it posts one.
    pub body: Option<String>,
    /// Which fields it writes. The keys, not the localised names, because the
    /// keys are what every other command here takes.
    pub updates: Vec<String>,
}

/// A change Tracker applies on a schedule to whatever matches a filter.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AutoAction {
    pub id: String,
    pub name: String,
    pub active: bool,
    /// The kinds of action it performs — `Transition`, `Update`, and the rest.
    pub actions: Vec<String>,
    /// How often it runs, in seconds.
    pub interval: Option<u64>,
}

/// A change Tracker applies the moment something happens to an issue.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Trigger {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub actions: Vec<String>,
    /// How many conditions have to hold. The conditions themselves are a tree
    /// of Tracker's own classes, and printing it would be longer than it is
    /// useful.
    pub conditions: usize,
}

/// The `type` of each entry of an array, which is how Tracker names an action.
fn types_in(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("type").and_then(Value::as_str))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

impl Macro {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: id_of(value)?,
            name: named(value),
            body: value
                .get("body")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(ToOwned::to_owned),
            updates: value
                .get("issueUpdate")
                .and_then(Value::as_array)
                .map(|updates| {
                    updates
                        .iter()
                        .filter_map(|update| {
                            update
                                .get("field")
                                .and_then(|field| field.get("id"))
                                .and_then(Value::as_str)
                        })
                        .map(|id| id.rsplit("--").next().unwrap_or(id).to_owned())
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

impl AutoAction {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: id_of(value)?,
            name: named(value),
            active: value
                .get("active")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            actions: types_in(value.get("actions")),
            // Milliseconds on the wire; seconds is what a person says out loud.
            interval: value
                .get("intervalMillis")
                .and_then(Value::as_u64)
                .map(|millis| millis / 1000),
        })
    }
}

impl Trigger {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: id_of(value)?,
            name: named(value),
            active: value
                .get("active")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            actions: types_in(value.get("actions")),
            conditions: value
                .get("conditions")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
        })
    }
}

impl Client {
    /// Queues visible to the active profile.
    ///
    /// Tracker paginates this endpoint; the ceiling is deliberately generous
    /// because "how many queues can I see" is a question with a small answer,
    /// and a second page here would be surprising.
    pub async fn queues(&self) -> Result<Vec<Queue>, ApiError> {
        let raw = self.get_value("/v3/queues?perPage=1000", "queues").await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Queue::parse).collect())
            .unwrap_or_default())
    }

    /// The versions a queue defines.
    ///
    /// This is what an issue's `fixVersions` refers to; without it that field
    /// is an id with no meaning.
    pub async fn queue_versions(&self, key: &str) -> Result<Vec<Version>, ApiError> {
        let raw = self
            .get_value(
                &format!("/v3/queues/{key}/versions"),
                &format!("versions of queue {key}"),
            )
            .await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Version::parse).collect())
            .unwrap_or_default())
    }

    /// The tags in use in a queue.
    pub async fn queue_tags(&self, key: &str) -> Result<Vec<String>, ApiError> {
        let raw = self
            .get_value(
                &format!("/v3/queues/{key}/tags?perPage=1000"),
                &format!("tags of queue {key}"),
            )
            .await?;

        // Both shapes are accepted because the organisation this was written
        // against has no tags to answer with, and a listing that silently drops
        // every row is worse than one that reads a member it did not need.
        Ok(raw
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| match entry {
                        Value::String(name) => Some(name.clone()),
                        other => other
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Everything that changes issues in a queue on its own.
    ///
    /// Three requests, and a refusal of one of them is an answer rather than a
    /// failure: triggers need queue-owner rights, so a member of the queue gets
    /// two sections and Tracker's own words about the third. All three failing
    /// is a different thing — a queue that is not there, or a token that is not
    /// allowed — and is reported as the error it is.
    pub async fn queue_automation(&self, key: &str) -> Result<Automation, ApiError> {
        let mut unreadable = Vec::new();
        let mut refused = None;

        let mut section = |name: &'static str, result: Result<Value, ApiError>| match result {
            Ok(value) => value.as_array().cloned().unwrap_or_default(),
            Err(error) => {
                unreadable.push(Unreadable {
                    // Tracker answers a 403 here with the queue owner's record
                    // and no message at all, so there are no words of its own
                    // to pass through. Saying which right is missing is the
                    // useful sentence, and our generic 403 — which also blames
                    // the organisation header — is not it.
                    section: name,
                    reason: match error {
                        ApiError::Forbidden => {
                            format!("{name} are readable by the queue owner only (403)")
                        }
                        ref other => other.to_string(),
                    },
                });
                refused.get_or_insert(error);
                Vec::new()
            }
        };

        let macros = section(
            "macros",
            self.get_value(
                &format!("/v3/queues/{key}/macros"),
                &format!("macros of queue {key}"),
            )
            .await,
        );
        let autoactions = section(
            "autoactions",
            self.get_value(
                &format!("/v3/queues/{key}/autoactions"),
                &format!("autoactions of queue {key}"),
            )
            .await,
        );
        let triggers = section(
            "triggers",
            self.get_value(
                &format!("/v3/queues/{key}/triggers"),
                &format!("triggers of queue {key}"),
            )
            .await,
        );

        if unreadable.len() == 3 {
            return Err(refused.unwrap_or(ApiError::NotFound(format!("queue {key}"))));
        }

        Ok(Automation {
            macros: macros.iter().filter_map(Macro::parse).collect(),
            autoactions: autoactions.iter().filter_map(AutoAction::parse).collect(),
            triggers: triggers.iter().filter_map(Trigger::parse).collect(),
            unreadable,
        })
    }

    /// Who may do what in a queue.
    ///
    /// Two endpoints saying two different things. `permissions` is the rule as
    /// somebody configured it — named people, groups and *roles*; `access` is
    /// the list of people it comes out as. A role like "assignee" resolves per
    /// issue, so only the second answers "am I one of them" on its own.
    ///
    /// Both are refused together in the organisation this was checked against —
    /// one right governs the pair — but they are separate endpoints, and a
    /// section refused is still an answer while the other one stands.
    pub async fn queue_access(&self, key: &str) -> Result<QueueAccess, ApiError> {
        let mut unreadable = Vec::new();
        let mut refused = None;

        let mut section = |name: &'static str, result: Result<Value, ApiError>| match result {
            Ok(value) => Permission::parse_all(&value),
            Err(error) => {
                unreadable.push(Unreadable {
                    section: name,
                    // Tracker does say why here — "you have no right to view the
                    // queue's access rights" — but our 403 flattens that into a
                    // sentence that also blames the organisation header, which
                    // is the wrong suspect for this endpoint.
                    reason: match error {
                        ApiError::Forbidden => {
                            format!(
                                "{name} are readable only by those who may see queue rights (403)"
                            )
                        }
                        ref other => other.to_string(),
                    },
                });
                refused.get_or_insert(error);
                Vec::new()
            }
        };

        let permissions = section(
            "permissions",
            self.get_value(
                &format!("/v3/queues/{key}/permissions"),
                &format!("permissions of queue {key}"),
            )
            .await,
        );
        let access = section(
            "access",
            self.get_value(
                &format!("/v3/queues/{key}/access"),
                &format!("access of queue {key}"),
            )
            .await,
        );

        if unreadable.len() == 2 {
            return Err(match refused {
                // Both sections missing means the queue is, and saying so about
                // the queue reads better than about the first endpoint tried.
                Some(ApiError::NotFound(_)) | None => ApiError::NotFound(format!("queue {key}")),
                Some(other) => other,
            });
        }

        // Whose rights these are compared against. A failure here loses the
        // `you` column and nothing else, so it is not worth failing the command
        // that did answer.
        let you = match self.myself().await {
            Ok(user) => Some(user.id),
            Err(_) => None,
        };

        let team_without_access = if unreadable.is_empty() {
            self.team_without_access(key, &permissions, &access).await
        } else {
            Vec::new()
        };

        Ok(QueueAccess {
            permissions,
            access,
            you,
            team_without_access,
            unreadable,
        })
    }

    /// Members of the queue's team who hold no right in it.
    ///
    /// The team is a list of people, not a permission: Tracker's own access
    /// page calls the role "does not affect access". Someone added to the team
    /// and to nothing else cannot see the queue, and nothing says so.
    ///
    /// Left empty when a group holds a right: the resolved list may or may not
    /// spell a group's members out, and a false "has no access" is worse than
    /// saying nothing.
    async fn team_without_access(
        &self,
        key: &str,
        permissions: &[Permission],
        access: &[Permission],
    ) -> Vec<Holder> {
        if permissions
            .iter()
            .chain(access)
            .any(|entry| !entry.groups.is_empty())
        {
            return Vec::new();
        }
        let Ok(queue) = self
            .get_value(
                &format!("/v3/queues/{key}?expand=team"),
                &format!("team of queue {key}"),
            )
            .await
        else {
            return Vec::new();
        };
        queue
            .get("teamUsers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Holder::parse)
            .filter(|member| {
                !access
                    .iter()
                    .any(|entry| entry.users.iter().any(|holder| holder.id == member.id))
            })
            .collect()
    }

    /// `PATCH /v3/queues/{key}/permissions` — add or remove holders of rights.
    pub async fn update_queue_permissions(&self, key: &str, body: &Value) -> Result<(), ApiError> {
        self.send_value(
            reqwest::Method::PATCH,
            &format!("/v3/queues/{key}/permissions"),
            Some(body),
            &format!("permissions of queue {key}"),
        )
        .await?;
        Ok(())
    }

    /// One queue and its settings.
    pub async fn queue(&self, key: &str) -> Result<QueueSettings, ApiError> {
        let raw = self
            .get_value(&format!("/v3/queues/{key}"), &format!("queue {key}"))
            .await?;

        QueueSettings::parse(&raw).ok_or_else(|| ApiError::NotFound(format!("queue {key}")))
    }

    /// The parts of a queue that another queue can be built from.
    ///
    /// `issueTypesConfig` pairs each issue type with a workflow and a set of
    /// resolutions, and workflow ids are organisation-specific strings nobody
    /// has memorised. Copying them from a queue that already works is the only
    /// way to create one from a command line without asking for internals.
    pub async fn queue_blueprint(&self, key: &str) -> Result<Blueprint, ApiError> {
        let raw = self
            .get_value(
                &format!("/v3/queues/{key}?expand=all"),
                &format!("queue {key}"),
            )
            .await?;

        let named = |name: &str| {
            raw.get(name)
                .and_then(|field| field.get("key"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        };

        let types = raw
            .get("issueTypesConfig")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| {
                        Some(serde_json::json!({
                            "issueType": entry.get("issueType")?.get("key")?.as_str()?,
                            "workflow": entry.get("workflow")?.get("id")?.as_str()?,
                            "resolutions": entry
                                .get("resolutions")
                                .and_then(Value::as_array)
                                .map(|resolutions| {
                                    resolutions
                                        .iter()
                                        .filter_map(|resolution| {
                                            resolution.get("key").and_then(Value::as_str)
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default(),
                        }))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        if types.is_empty() {
            return Err(ApiError::NotFound(format!("issue types of queue {key}")));
        }

        Ok(Blueprint {
            default_type: named("defaultType"),
            default_priority: named("defaultPriority"),
            issue_types: types,
        })
    }

    /// Create a queue.
    pub async fn create_queue(&self, body: &Value) -> Result<QueueSettings, ApiError> {
        let (value, _) = self.post_value("/v3/queues", body, "queue").await?;

        QueueSettings::parse(&value)
            .ok_or_else(|| ApiError::NotFound("the created queue".to_owned()))
    }
}
