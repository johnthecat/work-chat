//! What the user does, for the app's log (crates/app/src/logs.rs): a line
//! when they do it, and one with the error, and the same details, when it
//! fails. Details are kinds, counts, sizes and IDs, never text, names or
//! file names; the log turns IDs into pseudonyms.

use std::future::Future;

use anyhow::Result;

/// The log target of user actions, which the log keeps at info.
pub const TARGET: &str = "action";

/// Log that the user did `what`, do it, and log its error with `what`.
pub(crate) async fn act<T>(what: String, run: impl Future<Output = Result<T>>) -> Result<T> {
    tracing::info!(target: TARGET, "{what}");
    let result = run.await;
    if let Err(error) = &result {
        tracing::error!(target: TARGET, "{what} failed: {error:#}");
    }
    result
}

/// Log what goes wrong out of sight: a message the send queue could not
/// send (the user sees it marked, but not why), and the connection to the
/// server dropping and coming back. Runs until aborted.
pub(crate) async fn watch(
    client: matrix_sdk::Client,
    mut states: impl futures_util::Stream<Item = matrix_sdk_ui::sync_service::State> + Unpin,
) {
    use futures_util::StreamExt as _;
    use matrix_sdk_ui::sync_service::State;

    let mut send_errors = client.send_queue().subscribe_errors();
    loop {
        tokio::select! {
            error = send_errors.recv() => match error {
                Ok(error) => tracing::error!(
                    "a message could not be sent: room {}, will retry {}: {:#}",
                    error.room_id,
                    error.is_recoverable,
                    anyhow::Error::from(error.error),
                ),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            },
            state = states.next() => match state {
                Some(State::Error(error)) => tracing::warn!("sync stopped: {:#}", anyhow::Error::from(error)),
                Some(State::Offline) => tracing::warn!("the server can't be reached; retrying"),
                Some(State::Running) => tracing::info!("syncing"),
                Some(_) => {}
                None => return,
            },
        }
    }
}
