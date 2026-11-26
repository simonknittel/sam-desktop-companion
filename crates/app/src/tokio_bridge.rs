//! The bridge between tokio and GPUI. GPUI runs its loop on the main thread,
//! and the library runs on a tokio runtime with its own threads. A GPUI task
//! can await a [`TokioTask`] and the `watch` channels of the library: they do
//! not need the tokio runtime of the thread that awaits them.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use gpui_kit::{App, Global};
use tokio::runtime::{Handle, Runtime};
use tokio::task::{JoinError, JoinHandle};

/// Two threads are sufficient for the network, the read of the log files and
/// the files of the settings. The blocking tasks have their own threads.
const WORKER_THREAD_COUNT: usize = 2;

/// The runtime writes its last values at a quit. The program does not wait
/// longer for a task that does not end.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// The tokio runtime of the program
pub struct TokioRuntime {
    runtime: Runtime,
}

impl TokioRuntime {
    pub fn start() -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREAD_COUNT)
            .thread_name("sam-tokio")
            .enable_all()
            .build()?;
        Ok(Self { runtime })
    }

    pub fn handle(&self) -> Handle {
        self.runtime.handle().clone()
    }

    /// Stops the tasks and the threads
    pub fn shut_down(self) {
        self.runtime.shutdown_timeout(SHUTDOWN_TIMEOUT);
    }
}

struct GlobalTokio(Handle);

impl Global for GlobalTokio {}

pub fn init(handle: Handle, cx: &mut App) {
    cx.set_global(GlobalTokio(handle));
}

pub fn handle(cx: &App) -> &Handle {
    &cx.global::<GlobalTokio>().0
}

/// Runs the future on tokio. The drop of the task stops the future.
pub fn spawn<Output: Send + 'static>(
    cx: &App,
    future: impl Future<Output = Output> + Send + 'static,
) -> TokioTask<Output> {
    TokioTask {
        join_handle: handle(cx).spawn(future),
    }
}

/// Runs the future on tokio to its end, without a result
pub fn spawn_detached(cx: &App, future: impl Future<Output = ()> + Send + 'static) {
    drop(handle(cx).spawn(future));
}

/// A task on tokio that a GPUI task can await
pub struct TokioTask<Output> {
    join_handle: JoinHandle<Output>,
}

impl<Output> Future for TokioTask<Output> {
    type Output = Result<Output, JoinError>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.join_handle).poll(context)
    }
}

impl<Output> Drop for TokioTask<Output> {
    fn drop(&mut self) {
        self.join_handle.abort();
    }
}
