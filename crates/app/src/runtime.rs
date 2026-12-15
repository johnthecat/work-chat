//! Bridge between GPUI's executor (UI thread) and the tokio runtime the
//! Matrix SDK needs.
//!
//! - [`spawn`] runs a future on tokio and gives back a GPUI task for its
//!   result. Dropping the GPUI task cancels the tokio task.
//! - [`run`] runs a fallible future on tokio and hands its result to the
//!   entity that started it, if that entity still exists.
//! - [`follow`] hands each value of a core `Feed` to an entity, for as
//!   long as the entity exists.
//! - [`run_with_progress`] is [`run`] for work that reports how far it got.
//! - [`run_in`] and [`follow_in`] are the same for handlers that need the
//!   entity's window.
//! - [`enter`] runs synchronous code inside the tokio context, for SDK calls
//!   that start background tasks (e.g. creating a `Feed`).

use std::{future::Future, time::Duration};

use anyhow::Result;
use gpui::{App, Context, Global, Task, Window};

struct Tokio(tokio::runtime::Handle);

impl Global for Tokio {}

pub fn init(handle: tokio::runtime::Handle, cx: &mut App) {
    cx.set_global(Tokio(handle));
}

fn handle(cx: &App) -> tokio::runtime::Handle {
    cx.global::<Tokio>().0.clone()
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn spawn<F>(cx: &App, future: F) -> Task<Result<F::Output>>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let mut join = AbortOnDrop(handle(cx).spawn(future));
    cx.background_executor().spawn(async move { Ok((&mut join.0).await?) })
}

/// Run `future` on tokio, then call `then` with its result on the entity
/// that started it, unless the entity is gone by then. Dropping the
/// returned task cancels both; `.detach()` it to let it finish.
pub fn run<T: 'static, R: Send + 'static>(
    cx: &mut Context<T>,
    future: impl Future<Output = Result<R>> + Send + 'static,
    then: impl FnOnce(&mut T, Result<R>, &mut Context<T>) + 'static,
) -> Task<()> {
    let task = spawn(cx, future);
    cx.spawn(async move |this, cx| {
        let result = task.await.flatten();
        this.update(cx, |this, cx| then(this, result, cx)).ok();
    })
}

/// [`run`], for work that reports how far it got: `work` gets a sender for
/// that, and `progress` gets the latest value on the entity a few times a
/// second until the work is done.
pub fn run_with_progress<T: 'static, R: Send + 'static, P: Clone + Send + Sync + 'static, F>(
    cx: &mut Context<T>,
    start: P,
    work: impl FnOnce(tokio::sync::watch::Sender<P>) -> F,
    then: impl FnOnce(&mut T, Result<R>, &mut Context<T>) + 'static,
    mut progress: impl FnMut(&mut T, P, &mut Context<T>) + 'static,
) -> Task<()>
where
    F: Future<Output = Result<R>> + Send + 'static,
{
    let (sender, mut seen) = tokio::sync::watch::channel(start);
    let finished = run(cx, work(sender), then);
    let progress = cx.spawn(async move |this, cx| {
        while seen.changed().await.is_ok() {
            let value = seen.borrow_and_update().clone();
            if this.update(cx, |this, cx| progress(this, value, cx)).is_err() {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(150)).await;
        }
    });
    cx.spawn(async move |_, _| {
        futures_util::future::join(finished, progress).await;
    })
}

/// Start a feed (inside tokio) and call `each` on the entity with every
/// value it yields. Stops when the entity is gone or the returned task is
/// dropped.
pub fn follow<T: 'static, U: Send + 'static>(
    cx: &mut Context<T>,
    feed: impl FnOnce() -> work_chat_core::Feed<U>,
    mut each: impl FnMut(&mut T, U, &mut Context<T>) + 'static,
) -> Task<()> {
    let mut feed = enter(cx, feed);
    cx.spawn(async move |this, cx| {
        while let Some(value) = feed.next().await {
            if this.update(cx, |this, cx| each(this, value, cx)).is_err() {
                break;
            }
        }
    })
}

/// [`run`], for a `then` that needs the window the entity is in.
pub fn run_in<T: 'static, R: Send + 'static>(
    window: &Window,
    cx: &mut Context<T>,
    future: impl Future<Output = Result<R>> + Send + 'static,
    then: impl FnOnce(&mut T, Result<R>, &mut Window, &mut Context<T>) + 'static,
) -> Task<()> {
    let task = spawn(cx, future);
    cx.spawn_in(window, async move |this, cx| {
        let result = task.await.flatten();
        this.update_in(cx, |this, window, cx| then(this, result, window, cx)).ok();
    })
}

/// [`follow`], for an `each` that needs the window the entity is in.
pub fn follow_in<T: 'static, U: Send + 'static>(
    window: &Window,
    cx: &mut Context<T>,
    feed: impl FnOnce() -> work_chat_core::Feed<U>,
    mut each: impl FnMut(&mut T, U, &mut Window, &mut Context<T>) + 'static,
) -> Task<()> {
    let mut feed = enter(cx, feed);
    cx.spawn_in(window, async move |this, cx| {
        while let Some(value) = feed.next().await {
            if this.update_in(cx, |this, window, cx| each(this, value, window, cx)).is_err() {
                break;
            }
        }
    })
}

pub fn enter<R>(cx: &App, f: impl FnOnce() -> R) -> R {
    let handle = handle(cx);
    let _guard = handle.enter();
    f()
}
