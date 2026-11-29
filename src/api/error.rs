//! Typed API failures.
//!
//! The variants exist so the shell can map them to distinct exit codes and to
//! actionable messages; a single opaque "request failed" would make both
//! impossible.

use crate::exit::ExitCode;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    // A bare "transport error" left two questions open: whether this is a
    // flaky network or a proxy or certificate problem, and, after a write,
    // whether retrying would post the same comment twice. The message answers
    // both, because the shell prints the message and not the source chain.
    #[error("{}", transport_message(.source, .request.as_ref()))]
    Transport {
        source: reqwest::Error,
        /// What was being sent, when the failure happened on the way to an
        /// answer rather than while building the client.
        request: Option<InFlight>,
    },
    #[error("not authenticated: the token was rejected (401)")]
    Unauthorized,
    #[error("forbidden (403): the account lacks rights, or the organisation header is wrong")]
    Forbidden,
    // The Wiki's refusal has a likelier cause than Tracker's: a token issued
    // before the Wiki permission was added to the application. Saying so turns
    // a rights puzzle into one command.
    #[error(
        "the Wiki refused this token: it needs the wiki:read permission — sign in again \
         with `ytcli auth login` — or this account cannot see that page"
    )]
    WikiForbidden,
    // The Wiki answers 403 with `FORCED_SYNC_REQUIRED` when it has never heard of
    // the organisation: the Wiki was not opened there yet. No sign-in fixes
    // that, so blaming the token would send people round in circles.
    #[error(
        "the Wiki is not set up in this organisation yet — open https://wiki.yandex.ru once, \
         signed in to it, and try again"
    )]
    WikiNotEnabled,
    // Reading and writing are separate permissions, and a token signed in for
    // reading only is refused every write. A 403 that says why is reported as
    // what it says (`WikiRejected`); this is the one that came with nothing,
    // so both likely causes are named rather than the token blamed outright.
    #[error(
        "the Wiki refused this write (403) without saying why: either the token lacks the \
         wiki:write permission — sign in again with `ytcli auth login` — or this account \
         may not edit or create pages there (`ytcli wiki access <page>` shows who may)"
    )]
    WikiWriteForbidden,
    #[error("{0} not found")]
    NotFound(String),
    #[error("rate limited by Tracker (429)")]
    RateLimited,
    #[error("Tracker rejected the request ({status}): {message}")]
    Rejected {
        status: reqwest::StatusCode,
        message: String,
    },
    // The Wiki and Tracker share a client, and a refusal that names the wrong
    // one sends the reader to look at identities in the system that did not
    // answer.
    #[error("the Wiki rejected the request ({status}): {message}")]
    WikiRejected {
        status: reqwest::StatusCode,
        message: String,
    },
    #[error("could not decode the Tracker response")]
    Decode(#[source] serde_json::Error),
}

impl From<reqwest::Error> for ApiError {
    fn from(source: reqwest::Error) -> Self {
        Self::Transport {
            source,
            request: None,
        }
    }
}

/// A request that was on its way when the transport failed.
#[derive(Debug, Clone)]
pub struct InFlight {
    pub method: reqwest::Method,
    /// Whether repeating it could change something twice.
    pub effect: Effect,
    /// Which service it was addressed to: the Wiki shares the client.
    pub service: &'static str,
    /// The client's timeout, which is what "timed out" was measured against.
    pub timeout: std::time::Duration,
}

/// Whether a request only reads, so repeating it is harmless.
///
/// Not the same as its method: a search is a POST, and a POST that only reads
/// must not be reported as a write that may have landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    Write,
}

impl ApiError {
    /// Say what was being sent when the transport failed.
    #[must_use]
    pub fn in_flight(self, request: InFlight) -> Self {
        match self {
            Self::Transport {
                source,
                request: None,
            } => Self::Transport {
                source,
                request: Some(request),
            },
            other => other,
        }
    }

    #[must_use]
    pub fn exit_code(&self) -> ExitCode {
        match self {
            Self::Unauthorized | Self::WikiForbidden | Self::WikiWriteForbidden => ExitCode::Auth,
            Self::NotFound(_) => ExitCode::NotFound,
            Self::Forbidden
            | Self::WikiNotEnabled
            | Self::RateLimited
            | Self::Rejected { .. }
            | Self::WikiRejected { .. } => ExitCode::ApiRejected,
            Self::Transport { .. } | Self::Decode(_) => ExitCode::Failure,
        }
    }
}

/// The transport failure as one line: what went wrong underneath, which
/// request it was, and for a write whether it can have reached the server.
fn transport_message(source: &reqwest::Error, request: Option<&InFlight>) -> String {
    use std::fmt::Write as _;

    let service = request.map_or("Tracker", |request| request.service);
    let mut out = format!(
        "transport error talking to {service}: {}",
        cause(source, request)
    );

    if let Some(url) = source.url() {
        let method = request.map_or_else(String::new, |request| format!("{} ", request.method));
        let _ = write!(out, " ({method}{})", url.path());
    }

    if request.is_some_and(|request| request.effect == Effect::Write) {
        // A connect failure is the one case known to have sent nothing. Past
        // that point the body may have been read and acted on even though no
        // answer came back, so the honest advice is to look before retrying.
        if source.is_connect() {
            out.push_str("; the request was not sent, so it is safe to retry");
        } else {
            let _ = write!(
                out,
                "; the request may have reached {service}: check whether the change was made \
                 before retrying"
            );
        }
    }
    out
}

/// The innermost reason, which is the one that tells a timeout from a refused
/// connection from a certificate problem; the layers above it only repeat
/// "error sending request".
fn cause(source: &reqwest::Error, request: Option<&InFlight>) -> String {
    if source.is_timeout()
        && let Some(request) = request
    {
        return format!("timed out after {}s", request.timeout.as_secs());
    }

    let mut innermost: &dyn std::error::Error = source;
    while let Some(next) = innermost.source() {
        innermost = next;
    }
    let text = innermost.to_string();
    if source.is_connect() {
        format!("could not connect: {text}")
    } else {
        text
    }
}
