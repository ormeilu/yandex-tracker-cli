//! Dictionaries, fields, templates and link types: the vocabulary issues are described in.

use serde_json::Value;

use crate::api::Client;
use crate::api::error::ApiError;
use crate::api::models::DictEntry;
use crate::api::parse;

/// Which organisation-wide dictionary to read.
///
/// The four endpoints answer with the same shape but are not spelled the way
/// the values are: the endpoint is `issuetypes`, the field on an issue is
/// `type`, and the flag people reach for is `--type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dictionary {
    Types,
    Priorities,
    Statuses,
    Resolutions,
}

impl Dictionary {
    /// Every dictionary, in the order a listing shows them: what an issue *is*,
    /// then how urgent, then where it stands, then how it ended.
    pub const ALL: [Self; 4] = [
        Self::Types,
        Self::Priorities,
        Self::Statuses,
        Self::Resolutions,
    ];

    #[must_use]
    pub fn path(self) -> &'static str {
        match self {
            Self::Types => "issuetypes",
            Self::Priorities => "priorities",
            Self::Statuses => "statuses",
            Self::Resolutions => "resolutions",
        }
    }

    /// What to call it in output, singular-free: these are always lists.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Types => "types",
            Self::Priorities => "priorities",
            Self::Statuses => "statuses",
            Self::Resolutions => "resolutions",
        }
    }
}

/// Which templates are being asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateKind {
    Issue,
    Comment,
}

impl TemplateKind {
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::Issue => "issueTemplates",
            Self::Comment => "commentTemplates",
        }
    }
}

/// One template, reduced to what a listing shows.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    /// The queue a template belongs to, when it belongs to one.
    pub queue: Option<String>,
    pub author: Option<String>,
}

impl Template {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: match value.get("id")? {
                Value::String(id) => id.clone(),
                other => other.to_string(),
            },
            name: value
                .get("name")
                .or_else(|| value.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            queue: value
                .get("queue")
                .and_then(|queue| queue.get("key").or_else(|| queue.get("id")).or(Some(queue)))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            author: value
                .get("createdBy")
                .or_else(|| value.get("author"))
                .and_then(|user| {
                    user.get("login")
                        .or_else(|| user.get("display"))
                        .or_else(|| user.get("id"))
                })
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

/// One field of a queue. `queue fields` is how a caller learns the keys that
/// `--fields` and `--set` accept, so the key matters more than the name here.
#[derive(Debug, Clone, serde::Serialize)]
pub struct QueueField {
    pub key: String,
    pub name: String,
    pub field_type: String,
    /// A field Tracker ships with, as opposed to one this queue defines.
    pub system: bool,
}

impl QueueField {
    fn parse(value: &Value) -> Option<Self> {
        let id = value.get("id").and_then(Value::as_str)?;
        Some(Self {
            // Custom fields are addressed by the trailing segment of a
            // dotted id (`60...--storyPoints`), which is what the API accepts
            // back and what a caller can reasonably type.
            key: id.rsplit("--").next().unwrap_or(id).to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned(),
            field_type: value
                .get("schema")
                .and_then(|schema| schema.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            system: !id.contains("--"),
        })
    }
}

/// One kind of relationship two issues can have.
///
/// Deliberately not folded into [`Dictionary`]: the four dictionaries are values
/// a *field* takes and share one shape, and this has neither a key nor a name —
/// it has an id and two labels, one per direction. It is also not the vocabulary
/// a write takes, which is the whole reason it is worth printing.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LinkType {
    pub id: String,
    /// Tracker's wording for the end the link points away from.
    pub outward: Option<String>,
    /// Tracker's wording for the end it points at.
    pub inward: Option<String>,
}

impl LinkType {
    fn parse(value: &Value) -> Option<Self> {
        let text = |member: &str| {
            value
                .get(member)
                .and_then(Value::as_str)
                .map(str::to_lowercase)
        };
        Some(Self {
            id: value.get("id").and_then(Value::as_str)?.to_owned(),
            outward: text("outward"),
            inward: text("inward"),
        })
    }
}

/// One field's definition: what it holds, whether it can be written, and what
/// values it accepts.
///
/// `queue fields` lists the keys; this answers the question that follows, which
/// is the one `--set` is otherwise guessing at.
#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldSpec {
    pub key: String,
    pub name: String,
    /// `string`, `float`, `user`, `datetime` — Tracker's own vocabulary, which
    /// is what its error messages quote back.
    pub field_type: String,
    /// What one element is, when the field holds several of them. `None` means
    /// the field takes a single value.
    pub items: Option<String>,
    pub required: bool,
    pub readonly: bool,
    /// Where Tracker files the field: `Системные`, `Agile`, and whatever the
    /// organisation added. In the organisation's own language.
    pub category: Option<String>,
    /// How the accepted values are decided, when they are decided at all.
    pub options: Option<FieldOptions>,
}

/// What a constrained field will accept.
///
/// Two cases, and telling them apart is the point: a fixed list carries its
/// values here, and everything else names a provider that answers from
/// somewhere else in the organisation — the directory, the queue, the board.
#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldOptions {
    /// Tracker's class name for the provider, passed through unchanged: an
    /// unrecognised one still says something, and inventing a friendlier word
    /// for it would only be a word we would have to keep in step.
    pub provider: String,
    pub values: Vec<String>,
}

impl FieldSpec {
    /// Whether the field takes people: one person, or a list of them.
    #[must_use]
    pub fn holds_people(&self) -> bool {
        self.field_type == "user" || self.items.as_deref() == Some("user")
    }

    fn parse(value: &Value) -> Option<Self> {
        let id = value.get("id").and_then(Value::as_str)?;
        let schema = value.get("schema");
        let string_at = |parent: Option<&Value>, member: &str| {
            parent
                .and_then(|parent| parent.get(member))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        };

        let options = value.get("optionsProvider").map(|provider| FieldOptions {
            provider: provider
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            // Values arrive as whatever the field holds — the numbers 0 and 1
            // for a flag, strings for a list — and a caller has to type them
            // back either way.
            values: provider
                .get("values")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .map(|value| match value {
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        });

        Some(Self {
            key: id.rsplit("--").next().unwrap_or(id).to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned(),
            field_type: string_at(schema, "type").unwrap_or_else(|| "unknown".to_owned()),
            items: string_at(schema, "items"),
            required: schema
                .and_then(|schema| schema.get("required"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            readonly: value
                .get("readonly")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            category: string_at(value.get("category"), "display"),
            options,
        })
    }
}

impl Client {
    /// Every kind of link two issues can have.
    ///
    /// Small, fixed and organisation-wide — six entries in the organisation
    /// this was checked against, `cloners` among them, which no write in this
    /// tool can produce.
    pub async fn link_types(&self) -> Result<Vec<LinkType>, ApiError> {
        let raw = self.get_value("/v3/linktypes", "link types").await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(LinkType::parse).collect())
            .unwrap_or_default())
    }

    /// One of the four organisation-wide dictionaries.
    ///
    /// Small and unpaged — the largest of the four is statuses, in the dozens —
    /// so this asks for the whole thing and says nothing about pages.
    pub async fn dictionary(&self, kind: Dictionary) -> Result<Vec<DictEntry>, ApiError> {
        let raw = self
            .get_value(&format!("/v3/{}", kind.path()), kind.path())
            .await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(parse::dict_entry).collect())
            .unwrap_or_default())
    }

    /// The fields a queue defines itself.
    ///
    /// Not a subset of [`Self::queue_fields`], which lists everything the queue
    /// can use: a local field belongs to the queue, is invisible to the
    /// organisation-wide listing, and cannot be fetched through `/v3/fields` at
    /// all. So these carry their full definition — what they accept included —
    /// because there is no second command that could answer that for them.
    pub async fn queue_local_fields(&self, key: &str) -> Result<Vec<FieldSpec>, ApiError> {
        let raw = self
            .get_value(
                &format!("/v3/queues/{key}/localFields"),
                &format!("local fields of queue {key}"),
            )
            .await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(FieldSpec::parse).collect())
            .unwrap_or_default())
    }

    /// Every field defined in the organisation, not just one queue's.
    ///
    /// `queue fields` answers "what can I set on an issue here"; this answers
    /// "what exists at all", which is the question behind a field that a queue
    /// does not show.
    pub async fn fields(&self) -> Result<Vec<QueueField>, ApiError> {
        let raw = self.get_value("/v3/fields", "fields").await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(QueueField::parse).collect())
            .unwrap_or_default())
    }

    /// One field's definition, by the key `queue fields` prints.
    ///
    /// A local field defined inside one queue is not reachable here — it lives
    /// under the queue — and Tracker answers 404 for it, which is the honest
    /// answer rather than one worth papering over.
    pub async fn field(&self, key: &str) -> Result<FieldSpec, ApiError> {
        let raw = self
            .get_value(&format!("/v3/fields/{key}"), &format!("field {key}"))
            .await?;

        FieldSpec::parse(&raw).ok_or_else(|| ApiError::NotFound(format!("field {key}")))
    }

    /// Issue or comment templates.
    ///
    /// The path is `issueTemplates` and `commentTemplates`; there is no
    /// `_templates` collection, which is worth writing down because every
    /// plausible guess at one answers 400 or 404.
    pub async fn templates(&self, kind: TemplateKind) -> Result<Vec<Template>, ApiError> {
        let raw = self
            .get_value(&format!("/v3/{}", kind.path()), kind.path())
            .await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Template::parse).collect())
            .unwrap_or_default())
    }

    /// The fields of a queue, including custom ones, as `(key, name, type)`.
    pub async fn queue_fields(&self, key: &str) -> Result<Vec<QueueField>, ApiError> {
        let raw = self
            .get_value(
                &format!("/v3/queues/{key}/fields"),
                &format!("queue {key} fields"),
            )
            .await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(QueueField::parse).collect())
            .unwrap_or_default())
    }
}
