//! Boards, sprints and components.

use serde_json::Value;

use crate::api::Client;
use crate::api::error::ApiError;
use crate::api::{id_of, named};

/// A board, reduced to what a listing shows.
///
/// Columns are the reason to look at a board from a command line: they are the
/// statuses the board arranges work by, in the order it arranges them.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub columns: Vec<String>,
    /// The field the board estimates by, when it estimates.
    pub estimate_by: Option<String>,
    pub owner: Option<String>,
}

impl Board {
    fn parse(value: &Value) -> Option<Self> {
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
            columns: value
                .get("columns")
                .and_then(Value::as_array)
                .map(|columns| {
                    columns
                        .iter()
                        .filter_map(|column| {
                            column
                                .get("display")
                                .or_else(|| column.get("id"))
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            estimate_by: value
                .get("estimateBy")
                .and_then(|field| field.get("id").or_else(|| field.get("display")))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            // Boards carry `createdBy`, not a lead, and a real organisation
            // showed that user has a display name and no login.
            owner: value
                .get("createdBy")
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

/// One sprint of a board.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Sprint {
    pub id: String,
    pub name: String,
    pub status: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    /// Which board it belongs to. Absent when the sprint was read through that
    /// board, which already named it, and present when it was listed across the
    /// organisation, where it is what makes two sprints called "Sprint 1"
    /// tellable apart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,
}

impl Sprint {
    fn parse(value: &Value) -> Option<Self> {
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
            status: value
                .get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            start: value
                .get("startDate")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            end: value
                .get("endDate")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            board: value
                .get("board")
                .and_then(|board| board.get("display").or_else(|| board.get("id")))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

/// A part of the product a queue splits its work by.
///
/// `components` is a field on every issue, and until it could be listed a write
/// to it was a guess. Half of them have no lead, so that column is genuinely
/// optional rather than defensively so.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Component {
    pub id: String,
    pub name: String,
    /// The queue it belongs to. A component belongs to exactly one.
    pub queue: Option<String>,
    pub lead: Option<String>,
    /// Whether adding this component assigns the issue to its lead. It changes
    /// what a write does, which is why it is a column and not a detail.
    pub assign_auto: bool,
    pub description: Option<String>,
}

impl Component {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: id_of(value)?,
            name: named(value),
            queue: value
                .get("queue")
                .and_then(|queue| queue.get("key").or_else(|| queue.get("display")))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            lead: value
                .get("lead")
                .and_then(|lead| {
                    lead.get("login")
                        .or_else(|| lead.get("display"))
                        .or_else(|| lead.get("id"))
                })
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            assign_auto: value
                .get("assignAuto")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            description: value
                .get("description")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(ToOwned::to_owned),
        })
    }
}

impl Client {
    /// The components of one queue, or of the whole organisation.
    ///
    /// Tracker filters by queue itself, so `--queue` is a different path rather
    /// than a listing narrowed here: asking for every component in order to
    /// throw most of them away is the kind of cost this tool exists to avoid.
    pub async fn components(&self, queue: Option<&str>) -> Result<Vec<Component>, ApiError> {
        let (path, what) = match queue {
            Some(queue) => (
                format!("/v3/queues/{queue}/components"),
                format!("components of queue {queue}"),
            ),
            None => ("/v3/components".to_owned(), "components".to_owned()),
        };
        let raw = self.get_value(&path, &what).await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Component::parse).collect())
            .unwrap_or_default())
    }

    /// Boards visible to the active profile.
    ///
    /// Not paginated by the endpoint, and not by us: an organisation has boards
    /// in the dozens, not the thousands.
    pub async fn boards(&self) -> Result<Vec<Board>, ApiError> {
        let raw = self.get_value("/v3/boards", "boards").await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Board::parse).collect())
            .unwrap_or_default())
    }

    /// One board.
    pub async fn board(&self, id: &str) -> Result<Board, ApiError> {
        let raw = self
            .get_value(&format!("/v3/boards/{id}"), &format!("board {id}"))
            .await?;

        Board::parse(&raw).ok_or_else(|| ApiError::NotFound(format!("board {id}")))
    }

    /// The sprints of a board.
    ///
    /// A board that cannot have sprints answers with a refusal rather than an
    /// empty list, and that refusal is passed through as Tracker worded it: a
    /// kanban board having no sprints is Tracker's answer to the question, not
    /// a failure of the command, and inventing an empty list here would hide
    /// which of the two happened.
    pub async fn sprints(&self, board: &str) -> Result<Vec<Sprint>, ApiError> {
        let raw = self
            .get_value(
                &format!("/v3/boards/{board}/sprints"),
                &format!("board {board} sprints"),
            )
            .await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Sprint::parse).collect())
            .unwrap_or_default())
    }

    /// `GET /v3/sprints/{id}` — one sprint.
    ///
    /// How far through it is takes two counts on top of this, which is why it
    /// is a command of its own rather than a column in the listing: in a
    /// listing it would be two requests per row.
    pub async fn sprint(&self, id: &str) -> Result<Sprint, ApiError> {
        let raw = self
            .get_value(&format!("/v3/sprints/{id}"), &format!("sprint {id}"))
            .await?;
        Sprint::parse(&raw).ok_or_else(|| ApiError::NotFound(format!("sprint {id}")))
    }

    /// Every sprint in the organisation.
    ///
    /// `board sprints ID` needs the board first, and a sprint name is a thing
    /// people say without knowing which board it belongs to. This is the same
    /// records with the board named on each.
    pub async fn all_sprints(&self) -> Result<Vec<Sprint>, ApiError> {
        let raw = self.get_value("/v3/sprints", "sprints").await?;

        Ok(raw
            .as_array()
            .map(|entries| entries.iter().filter_map(Sprint::parse).collect())
            .unwrap_or_default())
    }
}
