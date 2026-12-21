//! The handle of a task that stops the task at its drop

use tokio::task::JoinHandle;

pub(crate) struct AbortOnDrop<Output>(pub(crate) JoinHandle<Output>);

impl<Output> Drop for AbortOnDrop<Output> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
