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

#[derive(Default, Props)]
pub struct WorkspaceProps {
    pub layout: Layout,
    pub children: Vec<AnyElement<'static>>,
}

/// Declares a workspace and collects its pane children during reconciliation.
pub struct Workspace;

#[derive(Default)]
struct Declarations(Mutex<Vec<DeclaredPane>>);

impl Component for Workspace {
    type Props<'a> = WorkspaceProps;

    fn new(_: &WorkspaceProps) -> Self {
        Self
    }

    fn update(&mut self, props: &mut WorkspaceProps, _: Hooks, updater: &mut ComponentUpdater) {
        let handle = updater
            .get_context::<WorkspaceHandle>()
            .expect("Workspace requires umux::run")
            .clone();
        let declarations = Arc::new(Declarations::default());
        updater.update_children(
            props.children.iter_mut(),
            Some(Context::from_ref(&declarations)),
        );
        let panes = std::mem::take(&mut *declarations.0.lock().unwrap());
        let _ = handle.send(Message::Declare(props.layout, panes));
    }
}

pub struct PaneChildren(Option<Vec<AnyElement<'static>>>);

impl Default for PaneChildren {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl Extend<AnyElement<'static>> for PaneChildren {
    fn extend<T: IntoIterator<Item = AnyElement<'static>>>(&mut self, children: T) {
        self.0.get_or_insert_with(Vec::new).extend(children);
    }
}

#[derive(Default, Props)]
pub struct PaneProps {
    #[iocraft(required)]
    pub id: String,
    pub title: String,
    pub placement: Option<Placement>,
    pub children: PaneChildren,
}

/// Declares a named render root. Use the same iocraft key and ID for a dynamic pane.
pub struct Pane;

impl Component for Pane {
    type Props<'a> = PaneProps;

    fn new(_: &PaneProps) -> Self {
        Self
    }

    fn update(&mut self, props: &mut PaneProps, _: Hooks, updater: &mut ComponentUpdater) {
        let declarations = updater
            .get_context::<Arc<Declarations>>()
            .expect("Pane must be declared inside Workspace");
        declarations.0.lock().unwrap().push(DeclaredPane {
            id: props.id.clone(),
            title: props.title.clone(),
            placement: props.placement.clone(),
            children: props.children.0.take(),
        });
    }
}

#[derive(Default)]
struct Children {
    current: Vec<AnyElement<'static>>,
    pending: Option<Vec<AnyElement<'static>>>,
}

#[derive(Default)]
pub(crate) struct PaneContent {
    children: Mutex<Children>,
    wake: AtomicWaker,
}

impl PaneContent {
    pub(crate) fn set(&self, children: Vec<AnyElement<'static>>) {
        self.children.lock().unwrap().pending = Some(children);
        self.wake.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::Surface;
    use std::{io, time::Duration};

    #[derive(Props)]
    struct CounterProps {
        #[iocraft(required)]
        label: String,
    }

    #[component]
    fn Counter(mut hooks: Hooks, props: &CounterProps) -> impl Into<AnyElement<'static>> {
        let mut count = hooks.use_state(|| 0);
        hooks.use_terminal_events(move |event| {
            if matches!(event, TerminalEvent::Key(key) if key.code == KeyCode::Char('+')) {
                count += 1;
            }
        });
        element!(Text(content: format!("{}: {}", props.label, count.get())))
    }

    fn counter(label: &'static str) -> AnyElement<'static> {
        element!(Counter(key: "counter", label: label)).into_any()
    }

}
