use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use futures::{Stream, task::AtomicWaker};
use iocraft::prelude::*;
use iocraft::{ComponentUpdater, Context, Hook};
use tokio::sync::watch;
use tokio_stream::wrappers::WatchStream;

use crate::runtime::{DeclaredPane, Layout, Message, Placement, WorkspaceHandle};

/// Reactive state shared by components in separate pane roots.
pub struct Shared<T>(watch::Sender<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self(watch::channel(value).0)
    }

    pub fn set(&self, value: T) {
        self.0.send_replace(value);
    }

    pub fn update(&self, update: impl FnOnce(&mut T)) {
        self.0.send_modify(update);
    }

    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.0.borrow().clone()
    }
}

struct Subscription<T> {
    stream: WatchStream<T>,
    source: watch::Sender<T>,
}

impl<T: Clone + Send + Sync + 'static> Hook for Subscription<T> {
    fn poll_change(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        match Pin::new(&mut self.stream).poll_next(cx) {
            Poll::Ready(Some(_)) => Poll::Ready(()),
            _ => Poll::Pending,
        }
    }
}

/// Read shared state and redraw this component when it changes.
pub fn use_shared<T>(hooks: &mut Hooks, shared: &Shared<T>) -> T
where
    T: Clone + Send + Sync + 'static,
{
    let subscription = hooks.use_hook(|| Subscription {
        stream: WatchStream::from_changes(shared.0.subscribe()),
        source: shared.0.clone(),
    });
    if !subscription.source.same_channel(&shared.0) {
        subscription.stream = WatchStream::from_changes(shared.0.subscribe());
        subscription.source = shared.0.clone();
    }
    shared.get()
}

/// Get the running workspace from an app or pane component.
pub fn use_workspace(hooks: &Hooks) -> WorkspaceHandle {
    hooks
        .try_use_context::<WorkspaceHandle>()
        .expect("use_workspace requires an app started by umux::run")
        .clone()
}
