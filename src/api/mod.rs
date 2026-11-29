//! HTTP layer against the Tracker REST API.
//!
//! We talk to the API directly instead of using the official Python-era client:
//! see `docs/adr/0004-own-http-client.md`.

pub mod attachments;
pub mod boards;
pub mod bulk;
pub mod duration;
pub mod entities;
pub mod error;
pub mod fields;
pub mod issues;
pub mod models;
pub mod parse;
pub mod query;
pub mod queues;
pub mod users;
pub mod wiki;

pub use crate::api::boards::{Board, Component, Sprint};
pub use crate::api::bulk::{BulkChange, BulkOutcome};
pub use crate::api::fields::{
    Dictionary, FieldOptions, FieldSpec, LinkType, QueueField, Template, TemplateKind,
};
pub use crate::api::issues::Transition;
pub use crate::api::queues::{
    AutoAction, Automation, Blueprint, Holder, Macro, Permission, Queue, QueueAccess,
    QueueSettings, Trigger, Unreadable, Version,
};

use std::time::Duration;

use backon::{ExponentialBuilder, Retryable};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};

use serde_json::Value;

use crate::api::error::{ApiError, Effect, InFlight};
use crate::config::OrgKind;

/// Default API root. Overridable so tests can point at a `wiremock` server.
pub const DEFAULT_BASE_URL: &str = "https://api.tracker.yandex.net";

/// The host part of a URL, for comparing two of them.
fn host_of(url: &str) -> Option<String> {
    let without_scheme = url.split_once("://")?.1;
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    Some(authority.to_ascii_lowercase())
}

/// Everything the client needs to address one organisation as one account.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub base_url: String,
    /// The Wiki's root: same token, same organisation, different host.
    pub wiki_url: String,
    pub token: String,
    pub org_id: String,
    pub org_kind: OrgKind,
    pub timeout: Duration,
    /// Retry attempts for transport errors, 429 and 5xx. Client errors are never retried.
    pub retries: usize,
}

impl ClientConfig {
    #[must_use]
    pub fn new(token: String, org_id: String, org_kind: OrgKind) -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_owned(),
            wiki_url: wiki::DEFAULT_WIKI_URL.to_owned(),
            token,
            org_id,
            org_kind,
            timeout: Duration::from_secs(30),
            retries: 3,
        }
    }
}

/// A configured Tracker client.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base_url: String,
    wiki_url: String,
    retries: usize,
    /// Kept to say what a timeout was measured against.
    timeout: Duration,
    /// Which organisation this client talks to.
    ///
    /// The headers carry it already, but nothing can read them back, and one
    /// command can hold two clients: keys resolve per profile, and two profiles
    /// can be two organisations. A bulk change is one request to one of them.
    org: String,
}

impl Client {
    pub fn new(config: &ClientConfig) -> Result<Self, ApiError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(concat!("ytcli/", env!("CARGO_PKG_VERSION"))),
        );

        // A malformed token or org id must fail here, not as a confusing 401 later.
        let mut auth = HeaderValue::try_from(format!("OAuth {}", config.token))
            .map_err(|_| ApiError::Unauthorized)?;
        auth.set_sensitive(true);
        headers.insert(AUTHORIZATION, auth);

        let org_header = HeaderName::from_static(config.org_kind.header_name());
        let org_value =
            HeaderValue::try_from(config.org_id.clone()).map_err(|_| ApiError::Forbidden)?;
        headers.insert(org_header, org_value);

        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .default_headers(headers)
            .build()?;

        Ok(Self {
            http,
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            wiki_url: config.wiki_url.trim_end_matches('/').to_owned(),
            retries: config.retries,
            timeout: config.timeout,
            org: config.org_id.clone(),
        })
    }

    /// The organisation id this client was built for.
    #[must_use]
    pub fn org(&self) -> &str {
        &self.org
    }

    /// Ask Tracker something no command asks yet.
    ///
    /// Compiled only for the `live` feature, which is how it stays a probe
    /// rather than product surface: a question we need answered once — what
    /// `markupType` actually does, whether a field still has the shape we
    /// believe — should not cost the binary a method that ships forever.
    #[cfg(feature = "live")]
    pub async fn probe_get(&self, path: &str) -> Result<Value, ApiError> {
        self.get_value(path, path).await
    }

    /// The same, for a body somebody has to send to find out.
    #[cfg(feature = "live")]
    pub async fn probe_post(&self, path: &str, body: &Value) -> Result<Value, ApiError> {
        let (value, _) = self.post_value(path, body, path).await?;
        Ok(value)
    }

    /// The same, for changing something that is already there.
    #[cfg(feature = "live")]
    pub async fn probe_patch(&self, path: &str, body: &Value) -> Result<Value, ApiError> {
        let (value, _) = self
            .send_value(reqwest::Method::PATCH, path, Some(body), path)
            .await?;
        Ok(value)
    }

    /// The same, for undoing what a live test made.
    #[cfg(feature = "live")]
    pub async fn probe_delete(&self, path: &str) -> Result<Value, ApiError> {
        let (value, _) = self
            .send_value(reqwest::Method::DELETE, path, None, path)
            .await?;
        Ok(value)
    }

    /// A POST that also hands back the response headers, which is where Tracker
    /// puts the pagination totals.
    async fn post_value(
        &self,
        path: &str,
        body: &Value,
        what: &str,
    ) -> Result<(Value, reqwest::header::HeaderMap), ApiError> {
        self.send_value(reqwest::Method::POST, path, Some(body), what)
            .await
    }

    /// A POST that only reads, such as a search or a count.
    ///
    /// Tracker searches by POST, and a search that fails in transit must not be
    /// reported as a write that may have landed.
    async fn query_value(
        &self,
        path: &str,
        body: &Value,
        what: &str,
    ) -> Result<(Value, reqwest::header::HeaderMap), ApiError> {
        let url = format!("{}{path}", self.base_url);
        self.send_as(reqwest::Method::POST, &url, Some(body), what, Effect::Read)
            .await
    }

    async fn send_value(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        what: &str,
    ) -> Result<(Value, reqwest::header::HeaderMap), ApiError> {
        let url = format!("{}{path}", self.base_url);
        self.send_url(method, &url, body, what).await
    }

    /// [`Self::send_value`] at a full address, for the Wiki's second host.
    async fn send_url(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
        what: &str,
    ) -> Result<(Value, reqwest::header::HeaderMap), ApiError> {
        let effect = if method == reqwest::Method::GET {
            Effect::Read
        } else {
            Effect::Write
        };
        self.send_as(method, url, body, what, effect).await
    }

    /// What a transport failure on this request should say about it.
    fn in_flight(&self, method: reqwest::Method, url: &str, effect: Effect) -> InFlight {
        // Both hosts can be the same stub in tests; Tracker is the default.
        let service = if url.starts_with(&self.wiki_url) && !url.starts_with(&self.base_url) {
            "the Wiki"
        } else {
            "Tracker"
        };
        InFlight {
            method,
            effect,
            service,
            timeout: self.timeout,
        }
    }

    async fn send_as(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
        what: &str,
        effect: Effect,
    ) -> Result<(Value, reqwest::header::HeaderMap), ApiError> {
        let send = || async {
            let mut request = self.http.request(method.clone(), url);
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = request.send().await?;
            let headers = response.headers().clone();
            let text = classify(response, what).await?;
            Ok((text, headers))
        };

        // Only reads are retried, searches included. Re-sending a create after
        // a timeout would risk a duplicate issue, which is worse than a clear
        // failure.
        let (text, headers) = if effect == Effect::Read {
            send.retry(
                ExponentialBuilder::default()
                    .with_max_times(self.retries)
                    .with_jitter(),
            )
            .when(is_retryable)
            .await
        } else {
            send().await
        }
        .map_err(|error| error.in_flight(self.in_flight(method.clone(), url, effect)))?;

        // A successful write may answer with an empty body.
        let value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).map_err(ApiError::Decode)?
        };
        Ok((value, headers))
    }

    async fn get_value(&self, path: &str, what: &str) -> Result<Value, ApiError> {
        Ok(self
            .send_value(reqwest::Method::GET, path, None, what)
            .await?
            .0)
    }
}

/// The `id` of anything under a queue, whether Tracker sent it as a number or a
/// string.
fn id_of(value: &Value) -> Option<String> {
    Some(match value.get("id")? {
        Value::String(id) => id.clone(),
        other => other.to_string(),
    })
}

fn named(value: &Value) -> String {
    value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Turn a response into either its body or a typed error.
///
/// `what` names the thing being fetched so a 404 can say which one, rather than
/// leaving the caller to guess between the issue and one of its subresources.
async fn classify(response: reqwest::Response, what: &str) -> Result<String, ApiError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response.text().await?);
    }

    let message = response.text().await.unwrap_or_default();
    // The typed error keeps only what a caller can act on; the body itself is
    // still worth a look when a refusal makes no sense, hence a debug line.
    tracing::debug!(%status, body = %message, "{what}: request refused");
    Err(match status.as_u16() {
        401 => ApiError::Unauthorized,
        // Only the Wiki says this, and it means the organisation, not the token.
        403 if message.contains("FORCED_SYNC_REQUIRED") => ApiError::WikiNotEnabled,
        // A 403 the Wiki explains — "no rights to create a page in this
        // section" — is an answer, not a permission puzzle: repeating it beats
        // guessing that the token is the problem.
        403 if wiki_explains(&message) => ApiError::Rejected {
            status,
            message: complaint(&message),
        },
        403 => ApiError::Forbidden,
        404 => ApiError::NotFound(what.to_owned()),
        429 => ApiError::RateLimited,
        _ => ApiError::Rejected {
            status,
            message: complaint(&message),
        },
    })
}

/// What Tracker actually said, out of the envelope it says it in.
///
/// A rejection arrives as `{"errors": …, "errorMessages": […], "statusCode": …}`,
/// and printing the whole envelope buries the one sentence a caller can act on
/// under punctuation it cannot. The body is kept verbatim when it is not that
/// shape, since an unrecognised error is exactly when guessing is worst.
fn complaint(body: &str) -> String {
    let messages = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            let mut said: Vec<String> = value
                .get("errorMessages")
                .and_then(Value::as_array)
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            // `errors` is keyed by field, and a field-level complaint is the
            // most specific thing in the envelope when it is there.
            if let Some(errors) = value.get("errors").and_then(Value::as_object) {
                said.extend(
                    errors
                        .iter()
                        .filter_map(|(field, text)| Some(format!("{field}: {}", text.as_str()?))),
                );
            }
            // The Wiki's envelope is `{"error_code", "debug_message", "message"}`:
            // the code is what a caller can match on, and whichever of the two
            // texts is filled says what went wrong — one is null or empty
            // depending on the refusal.
            if said.is_empty()
                && let Some(code) = value.get("error_code").and_then(Value::as_str)
            {
                let detail =
                    wiki_detail(&value, "debug_message").or_else(|| wiki_detail(&value, "message"));
                said.push(
                    detail.map_or_else(|| code.to_owned(), |detail| format!("{code}: {detail}")),
                );
            }
            (!said.is_empty()).then(|| said.join("; "))
        })
        .unwrap_or_else(|| body.to_owned());

    messages.chars().take(400).collect()
}

/// One of the Wiki envelope's two texts, when it is actually filled in.
fn wiki_detail<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

/// Whether a refusal is the Wiki's and comes with a sentence saying why.
///
/// A bare 403 is a rights puzzle the message has to help solve; one that
/// arrives with a reason is not, and the reason is what to repeat.
fn wiki_explains(body: &str) -> bool {
    serde_json::from_str::<Value>(body).is_ok_and(|value| {
        value.get("error_code").and_then(Value::as_str).is_some()
            && (wiki_detail(&value, "debug_message").is_some()
                || wiki_detail(&value, "message").is_some())
    })
}

/// Retry transport hiccups and server-side backpressure; never retry a request
/// the server has already judged invalid.
fn is_retryable(error: &ApiError) -> bool {
    match error {
        ApiError::RateLimited => true,
        ApiError::Transport { source, .. } => source.is_timeout() || source.is_connect(),
        ApiError::Rejected { status, .. } | ApiError::WikiRejected { status, .. } => {
            status.is_server_error()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Wiki refusal comes out as its code and its one useful sentence, not
    /// as the JSON it arrived in.
    #[test]
    fn a_wiki_refusal_is_its_code_and_its_reason() {
        let body = r#"{"error_code": "NO_PARENT_PAGE", "debug_message": "Immediate parent page does not exist", "message": null, "details": {"slug": "a/b"}}"#;
        assert_eq!(
            complaint(body),
            "NO_PARENT_PAGE: Immediate parent page does not exist"
        );
    }

    /// The Wiki fills `message` and leaves `debug_message` empty on a rights
    /// refusal; an empty string is not a reason, so the sentence still comes
    /// through.
    #[test]
    fn a_wiki_refusal_with_an_empty_debug_message_keeps_its_sentence() {
        let body = r#"{"error_code": "FORBIDDEN", "debug_message": "", "message": "No rights to create a page in this section", "details": null}"#;
        assert_eq!(
            complaint(body),
            "FORBIDDEN: No rights to create a page in this section"
        );
        assert!(wiki_explains(body));
    }

    /// A 403 with no sentence in it is still the rights puzzle it always was,
    /// and Tracker's envelope is not the Wiki's.
    #[test]
    fn a_refusal_without_a_reason_is_not_an_explanation() {
        assert!(!wiki_explains(""));
        assert!(!wiki_explains(
            r#"{"error_code": "FORBIDDEN", "debug_message": "", "message": null}"#
        ));
        assert!(!wiki_explains(
            r#"{"errors":{},"errorMessages":["forbidden"]}"#
        ));
    }

    /// The sentence a caller can act on, not the envelope it arrived in.
    #[test]
    fn a_rejection_reads_as_what_tracker_said() {
        assert_eq!(
            complaint(
                r#"{"errors":{},"errorMessages":["A board of this type cannot have sprints."],"statusCode":400}"#
            ),
            "A board of this type cannot have sprints."
        );
    }

    /// A field-level complaint names its field: `summary` being required is a
    /// different fix from `queue` being wrong.
    #[test]
    fn a_field_complaint_keeps_its_field() {
        assert_eq!(
            complaint(r#"{"errors":{"summary":"cannot be empty"},"errorMessages":[]}"#),
            "summary: cannot be empty"
        );
    }

    /// An unrecognised body is passed through: guessing is worst precisely when
    /// the error is one we have not seen.
    #[test]
    fn an_unfamiliar_body_survives_untouched() {
        assert_eq!(
            complaint("<html>gateway timeout</html>"),
            "<html>gateway timeout</html>"
        );
        assert_eq!(complaint("{}"), "{}");
    }

    #[test]
    fn host_comparison_ignores_scheme_path_and_case() {
        assert_eq!(
            host_of("https://API.tracker.yandex.net/v3/issues/PROJ-1"),
            host_of("https://api.tracker.yandex.net")
        );
    }

    /// The download URL is server-supplied. A different host must not match, or
    /// a crafted attachment could send this client — and its OAuth header —
    /// somewhere else entirely.
    #[test]
    fn a_different_host_does_not_match() {
        assert_ne!(
            host_of("https://evil.example.com/steal"),
            host_of("https://api.tracker.yandex.net")
        );
    }

    /// Nor a host that merely starts the same way.
    #[test]
    fn a_prefix_of_the_real_host_does_not_match() {
        assert_ne!(
            host_of("https://api.tracker.yandex.net.evil.com/steal"),
            host_of("https://api.tracker.yandex.net")
        );
    }

    #[test]
    fn a_port_is_part_of_the_host() {
        assert_ne!(
            host_of("http://127.0.0.1:9999/x"),
            host_of("http://127.0.0.1:8888")
        );
    }
}
