//! Transport fault classification and bounded retry for idempotent DSM reads.
//!
//! Write requests (`create`, `set`, `delete`, `upload`) must never go through these helpers: a
//! replayed write can create duplicate notes on the server.

use ds_types::ProtocolError;
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

const READ_BACKOFF_MS: [u64; 2] = [300, 900];
const READ_RETRY_BUDGET: Duration = Duration::from_secs(20);

/// Machine-readable class of a transport failure, carried as a stable prefix of the
/// [`ProtocolError::Transport`] message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportFault {
    /// The TCP or TLS connection was never established.
    Connect,
    /// Connecting or waiting for the response exceeded the deadline.
    Timeout,
    /// The established connection was reset or closed before the response completed.
    Interrupted,
    /// The server answered with a non-success HTTP status.
    Http(u16),
}

impl TransportFault {
    /// Classifies `err` from the structured `reqwest` error kind.
    pub(crate) fn from_reqwest(err: &reqwest::Error) -> Option<Self> {
        if err.is_timeout() {
            Some(Self::Timeout)
        } else if err.is_connect() {
            Some(Self::Connect)
        } else if err.is_request() || err.is_body() || err.is_decode() {
            Some(Self::Interrupted)
        } else {
            None
        }
    }

    /// Builds a transport error whose message starts with this fault's prefix.
    pub(crate) fn into_error(self, detail: &str) -> ProtocolError {
        ProtocolError::Transport(match self {
            Self::Connect => format!("[net:connect] {detail}"),
            Self::Timeout => format!("[net:timeout] {detail}"),
            Self::Interrupted => format!("[net:interrupted] {detail}"),
            Self::Http(status) => format!("[http:{status}] {detail}"),
        })
    }

    /// Recovers the fault recorded by [`Self::into_error`].
    pub(crate) fn of(err: &ProtocolError) -> Option<Self> {
        let ProtocolError::Transport(msg) = err else {
            return None;
        };
        let (tag, _) = msg.strip_prefix('[')?.split_once(']')?;
        match tag {
            "net:connect" => Some(Self::Connect),
            "net:timeout" => Some(Self::Timeout),
            "net:interrupted" => Some(Self::Interrupted),
            _ => tag.strip_prefix("http:")?.parse().ok().map(Self::Http),
        }
    }

    const fn is_transient(self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::Interrupted | Self::Http(408 | 429 | 500 | 502 | 503 | 504)
        )
    }
}

fn jitter() -> Duration {
    Duration::from_millis(u64::from(rand::random::<u8>()) / 2)
}

/// Runs an idempotent read up to 3 times, retrying transient transport faults only.
///
/// No retry starts once 20 seconds have passed since the first attempt.
pub(crate) async fn retry_idempotent<T, F, Fut>(mut op: F) -> Result<T, ProtocolError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ProtocolError>>,
{
    let started = Instant::now();
    for backoff_ms in READ_BACKOFF_MS {
        let err = match op().await {
            Ok(v) => return Ok(v),
            Err(err) => err,
        };
        let delay = Duration::from_millis(backoff_ms) + jitter();
        if !TransportFault::of(&err).is_some_and(TransportFault::is_transient)
            || started.elapsed() + delay > READ_RETRY_BUDGET
        {
            return Err(err);
        }
        tracing::debug!(error = %err, "transient read failure; retrying");
        tokio::time::sleep(delay).await;
    }
    op().await
}

/// Runs the opening pull request, retrying once when the established connection was dropped or the
/// server answered 5xx. Connect failures and timeouts return at once so offline detection and
/// endpoint roaming are not delayed.
pub(crate) async fn retry_opening_read<T, F, Fut>(mut op: F) -> Result<T, ProtocolError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ProtocolError>>,
{
    match op().await {
        Err(err)
            if matches!(
                TransportFault::of(&err),
                Some(TransportFault::Interrupted | TransportFault::Http(500..=599))
            ) =>
        {
            tracing::debug!(error = %err, "opening pull request interrupted; retrying once");
            tokio::time::sleep(Duration::from_millis(READ_BACKOFF_MS[0]) + jitter()).await;
            op().await
        }
        other => other,
    }
}
