use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;

use iocraft::Context;
use iocraft::prelude::*;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::{JoinHandle, LocalSet};

use crate::Shared;
use crate::component::{PaneContent, PaneRoot};
use crate::connection::{self, ClientLink};
use crate::embedded::{self, Scene};
use crate::rex::Rex;
use crate::surface::Surface;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Layout {
    #[default]
    Horizontal,
    Vertical,
    Sidebar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Above,
    Below,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Placement {
    pub anchor: String,
    pub direction: Direction,
    pub percent: u8,
}

impl Placement {
    pub fn new(anchor: impl Into<String>, direction: Direction, percent: u8) -> Self {
        Self {
            anchor: anchor.into(),
            direction,
            percent,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Host {
    #[default]
    Auto,
    Rex,
    Embedded,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneInfo {
    pub id: String,
    pub title: String,
    pub native_id: Option<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativePaneInfo {
    pub id: String,
    pub title: String,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceSnapshot {
    pub panes: Vec<PaneInfo>,
    pub native_panes: Vec<NativePaneInfo>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceEvent {
    Opened { id: String },
    Closed { id: String, by_host: bool },
    Error { message: String },
}

/// Queue workspace actions and subscribe to app and host pane state.
#[derive(Clone)]
pub struct WorkspaceHandle {
    messages: mpsc::UnboundedSender<Message>,
    snapshot: Shared<WorkspaceSnapshot>,
    events: broadcast::Sender<WorkspaceEvent>,
}

impl WorkspaceHandle {
    /// Reopen a pane which is still declared by the app.
    pub fn open(&self, id: impl Into<String>) -> io::Result<()> {
        self.send(Message::Open(id.into()))
    }

    /// Open a pane owned by this handle, without a corresponding `Pane` declaration.
    pub fn open_pane(
        &self,
        id: impl Into<String>,
        title: impl Into<String>,
        view: AnyElement<'static>,
        placement: Option<Placement>,
    ) -> io::Result<()> {
        self.send(Message::OpenPane(DeclaredPane {
            id: id.into(),
            title: title.into(),
            placement,
            children: Some(vec![view]),
        }))
    }

    pub fn close(&self, id: impl Into<String>) -> io::Result<()> {
        self.send(Message::Close(id.into()))
    }

    pub fn focus(&self, id: impl Into<String>) -> io::Result<()> {
        self.send(Message::Focus(id.into()))
    }

    pub fn focus_native(&self, id: impl Into<String>) -> io::Result<()> {
        self.send(Message::FocusNative(id.into()))
    }

    pub fn quit(&self) -> io::Result<()> {
        self.send(Message::Quit)
    }

    pub fn snapshot(&self) -> Shared<WorkspaceSnapshot> {
        self.snapshot.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WorkspaceEvent> {
        self.events.subscribe()
    }

    pub(crate) fn send(&self, message: Message) -> io::Result<()> {
        self.messages
            .send(message)
            .map_err(|_| io::Error::other("workspace has stopped"))
    }

    fn publish(&self, event: WorkspaceEvent) {
        if let WorkspaceEvent::Error { message } = &event {
            eprintln!("umux: {message}");
        }
        let _ = self.events.send(event);
    }
}

pub(crate) struct DeclaredPane {
    pub id: String,
    pub title: String,
    pub placement: Option<Placement>,
    pub children: Option<Vec<AnyElement<'static>>>,
}

pub(crate) enum Message {
    Declare(Layout, Vec<DeclaredPane>),
    Open(String),
    OpenPane(DeclaredPane),
    Close(String),
    Focus(String),
    FocusNative(String),
    Attach(ClientLink),
    Detach(u64),
    HostChanged,
    RootExited(String, u64, io::Result<()>),
    Quit,
}

pub fn run(app: impl FnOnce() -> AnyElement<'static>) -> io::Result<()> {
    run_with_host(Host::Auto, app)
}

pub fn run_with_host(host: Host, app: impl FnOnce() -> AnyElement<'static>) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    LocalSet::new().block_on(&runtime, async { connection::dispatch(host, app).await })
}

enum Target {
    Embedded,
    Rex { rex: Rex, socket: PathBuf },
}

impl Target {
    fn rex(&self) -> Option<&Rex> {
        match self {
            Self::Rex { rex, .. } => Some(rex),
            Self::Embedded => None,
        }
    }
}

struct Spec {
    dynamic: bool,
    title: String,
    placement: Option<Placement>,
    content: std::sync::Arc<PaneContent>,
}

struct RunningPane {
    ticket: u64,
    native_id: Option<String>,
    borrowed: bool,
    surface: Surface,
    root: JoinHandle<()>,
    connection: Option<JoinHandle<()>>,
}

impl Drop for RunningPane {
    fn drop(&mut self) {
        self.root.abort();
        if let Some(connection) = &self.connection {
            connection.abort();
        }
    }
}

struct Controller {
    target: Target,
    handle: WorkspaceHandle,
    scene: watch::Sender<Scene>,
    layout: Layout,
    order: Vec<String>,
    specs: BTreeMap<String, Spec>,
    active: BTreeMap<String, RunningPane>,
    suppressed: HashSet<String>,
    inventory: Vec<NativePaneInfo>,
    focus: Option<String>,
    next_ticket: u64,
    early_first: Option<ClientLink>,
    opened_any: bool,
}
