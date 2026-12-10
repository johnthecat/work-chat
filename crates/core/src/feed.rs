use tokio::task::JoinHandle;

/// A live stream of updates produced by a background tokio task.
///
/// Dropping the feed stops the task. It uses `tokio::sync` channels, which do
/// not need the tokio runtime, so the UI can await it on its own executor.
pub struct Feed<T> {
    receiver: tokio::sync::mpsc::UnboundedReceiver<T>,
    task: JoinHandle<()>,
}

impl<T: Send + 'static> Feed<T> {
    /// Spawn `producer` on the current tokio runtime; it sends updates into
    /// the provided sender until it returns or the feed is dropped.
    pub(crate) fn spawn<F, Fut>(producer: F) -> Self
    where
        F: FnOnce(tokio::sync::mpsc::UnboundedSender<T>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(producer(sender));
        Self { receiver, task }
    }

    /// The next update, or `None` once the producer has finished.
    pub async fn next(&mut self) -> Option<T> {
        self.receiver.recv().await
    }
}

impl<T> Drop for Feed<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}
