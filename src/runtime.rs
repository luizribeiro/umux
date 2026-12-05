use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::process::Command;

use iocraft::Context;
use iocraft::prelude::*;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalSize {
    pub columns: u16,
    pub rows: u16,
}

/// The workspace's available grid in terminal cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceExtent {
    Measured(TerminalSize),
    /// Derived from tiled host geometry and pane grids. Gutters and padding can affect it.
    Estimated(TerminalSize),
}

impl WorkspaceExtent {
    pub fn size(self) -> TerminalSize {
        match self {
            Self::Measured(size) | Self::Estimated(size) => size,
        }
    }
}

/// How the runtime routes Ctrl+Q.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QuitPolicy {
    #[default]
    HostShortcut,
    Application,
}

#[derive(Debug)]
pub enum PlacementError {
    InvalidPlacement,
    PaneUnavailable(String),
    Unsupported(io::Error),
    Host(io::Error),
    WorkspaceStopped,
}

impl std::fmt::Display for PlacementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPlacement => {
                f.write_str("placement requires distinct pane IDs and a percentage from 1 to 99")
            }
            Self::PaneUnavailable(id) => write!(f, "workspace pane is closed or unknown: {id}"),
            Self::Unsupported(error) => write!(f, "host cannot apply this placement: {error}"),
            Self::Host(error) => write!(f, "host rejected placement: {error}"),
            Self::WorkspaceStopped => f.write_str("workspace has stopped"),
        }
    }
}

impl std::error::Error for PlacementError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unsupported(error) | Self::Host(error) => Some(error),
            _ => None,
        }
    }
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
    extent: Shared<Option<WorkspaceExtent>>,
    events: broadcast::Sender<WorkspaceEvent>,
    floating_terminal: bool,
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

    /// Move an existing pane relative to another live app pane. The percentage belongs to
    /// the moved pane. Success means the layout was applied or was already in place.
    pub async fn place(
        &self,
        id: impl Into<String>,
        placement: Placement,
    ) -> Result<(), PlacementError> {
        let (reply, result) = oneshot::channel();
        self.send(Message::Place(id.into(), placement, reply))
            .map_err(|_| PlacementError::WorkspaceStopped)?;
        result.await.map_err(|_| PlacementError::WorkspaceStopped)?
    }

    /// Whether the selected workspace host can run a command in a floating terminal.
    pub fn supports_floating_terminal(&self) -> bool {
        self.floating_terminal
    }

    /// Run a command in a focused floating terminal over the app's window.
    ///
    /// Bounds are [left, top, width, height] as fractions of the window. The
    /// terminal closes when the command exits, the workspace shuts down, or
    /// the caller stops waiting. Stdio and custom environment are not forwarded.
    pub async fn run_floating_terminal(
        &self,
        title: impl Into<String>,
        bounds: [f64; 4],
        command: &Command,
    ) -> io::Result<()> {
        if !self.supports_floating_terminal() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this workspace host does not support floating terminals",
            ));
        }
        if command.get_envs().next().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "floating terminal commands cannot set environment variables",
            ));
        }
        let mut invocation = Command::new(command.get_program());
        invocation.args(command.get_args());
        if let Some(cwd) = command.get_current_dir() {
            invocation.current_dir(cwd);
        }
        let (reply, result) = oneshot::channel();
        self.send(Message::RunFloatingTerminal {
            title: title.into(),
            bounds,
            command: invocation,
            reply,
        })?;
        result
            .await
            .map_err(|_| io::Error::other("workspace has stopped"))?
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

    /// Observe the whole workspace, in terminal cells, with `use_shared`.
    /// A missing value means the host has yet to provide a coherent measurement.
    /// Rex estimates require one tiled region with compatible pane grids.
    pub fn extent(&self) -> Shared<Option<WorkspaceExtent>> {
        self.extent.clone()
    }

    fn set_extent(&self, extent: Option<WorkspaceExtent>) {
        if extent != self.extent.get() {
            self.extent.set(extent);
        }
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
    RunFloatingTerminal {
        title: String,
        bounds: [f64; 4],
        command: Command,
        reply: oneshot::Sender<io::Result<()>>,
    },
    Place(
        String,
        Placement,
        oneshot::Sender<Result<(), PlacementError>>,
    ),
    Extent(Option<WorkspaceExtent>),
    Attach(ClientLink),
    Detach(u64),
    HostChanged,
    RootExited(String, u64, io::Result<()>),
    Quit,
}

/// Run an owned iocraft element as the root of an umux workspace.
///
/// Call from a synchronous entry point. The workspace drives its own runtime.
pub trait WorkspaceExt: Into<AnyElement<'static>> {
    /// Run the workspace on the automatically detected host.
    fn run_workspace(self) -> io::Result<()> {
        self.run_workspace_on(Host::Auto)
    }

    /// Run the workspace on an explicitly selected host.
    fn run_workspace_on(self, host: Host) -> io::Result<()> {
        run_with_host(host, || self.into())
    }
}

impl<E: Into<AnyElement<'static>>> WorkspaceExt for E {}

pub fn run(app: impl FnOnce() -> AnyElement<'static>) -> io::Result<()> {
    run_with_host(Host::Auto, app)
}

pub fn run_with_host(host: Host, app: impl FnOnce() -> AnyElement<'static>) -> io::Result<()> {
    connection::run_legacy(host, app)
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
    embedded_tree: Option<embedded::SplitTree>,
    quit: QuitPolicy,
    order: Vec<String>,
    specs: BTreeMap<String, Spec>,
    active: BTreeMap<String, RunningPane>,
    suppressed: HashSet<String>,
    inventory: Vec<NativePaneInfo>,
    focus: Option<String>,
    next_ticket: u64,
    early_first: Option<ClientLink>,
    opened_any: bool,
    floating_tasks: JoinSet<()>,
    floating_shutdown: watch::Sender<bool>,
}

pub(crate) async fn run_controller(
    app: AnyElement<'static>,
    native: Option<(Rex, PathBuf, tokio::net::UnixListener)>,
    quit: QuitPolicy,
) -> io::Result<()> {
    let (messages, mut inbox) = mpsc::unbounded_channel();
    let (scene, scene_updates) = watch::channel(Scene::default());
    let handle = WorkspaceHandle {
        messages: messages.clone(),
        snapshot: Shared::new(WorkspaceSnapshot::default()),
        extent: Shared::new(None),
        events: broadcast::channel(64).0,
        floating_terminal: native.is_some(),
    };
    let (target, host_task, event_task) = if let Some((rex, socket, listener)) = native {
        let host_task = tokio::task::spawn_local(connection::listen(listener, messages.clone()));
        let watcher = rex.clone();
        let event_task = tokio::task::spawn_local(async move { watcher.watch(messages).await });
        (Target::Rex { rex, socket }, host_task, Some(event_task))
    } else {
        let host_task = tokio::task::spawn_local(embedded::run(scene_updates, messages, quit));
        (Target::Embedded, host_task, None)
    };
    let mut host_task = host_task;
    let mut root = element! {
        ContextProvider(value: Context::owned(handle.clone())) { #(app) }
    };
    let (_, app_backend) = Surface::new();
    let mut app = Box::pin(root.render_loop().backend(app_backend));
    let mut controller = Controller::new(target, handle, scene, quit);
    if let Err(error) = controller.observe().await {
        controller.error(error);
    }
    controller.publish();

    let result = loop {
        let message = tokio::select! {
            result = &mut app => break result,
            result = &mut host_task => break result.unwrap_or_else(|error| Err(io::Error::other(error))),
            signal = tokio::signal::ctrl_c(), if controller.target.rex().is_some() => {
                break signal;
            }
            message = inbox.recv() => message,
        };
        let Some(message) = message else { break Ok(()) };
        if matches!(message, Message::Quit) {
            break Ok(());
        }
        controller.process(message).await;
        if controller.opened_any && controller.active.is_empty() {
            break Ok(());
        }
    };

    controller.shutdown().await;
    if !host_task.is_finished() {
        host_task.abort();
    }
    if let Some(task) = event_task {
        task.abort();
    }
    result
}

impl Controller {
    fn new(
        target: Target,
        handle: WorkspaceHandle,
        scene: watch::Sender<Scene>,
        quit: QuitPolicy,
    ) -> Self {
        Self {
            target,
            handle,
            scene,
            layout: Layout::default(),
            embedded_tree: None,
            quit,
            order: Vec::new(),
            specs: BTreeMap::new(),
            active: BTreeMap::new(),
            suppressed: HashSet::new(),
            inventory: Vec::new(),
            focus: None,
            next_ticket: 1,
            early_first: None,
            opened_any: false,
            floating_tasks: JoinSet::new(),
            floating_shutdown: watch::channel(false).0,
        }
    }

    async fn process(&mut self, message: Message) {
        let result = match message {
            Message::Declare(layout, panes) => self.declare(layout, panes).await,
            Message::Open(id) => match self.observe().await {
                Ok(()) => self.open(&id).await,
                Err(error) => Err(error),
            },
            Message::OpenPane(pane) => self.open_dynamic(pane).await,
            Message::Close(id) => self.close(&id, false).await,
            Message::Focus(id) => self.focus(&id).await,
            Message::FocusNative(id) => self.focus_native(&id).await,
            Message::RunFloatingTerminal {
                title,
                bounds,
                command,
                reply,
            } => {
                self.run_floating_terminal(title, bounds, command, reply);
                return;
            }
            Message::Place(id, placement, reply) => {
                let result = self.place(&id, &placement).await;
                self.publish();
                let _ = reply.send(result);
                return;
            }
            Message::Extent(extent) => {
                self.handle.set_extent(extent);
                return;
            }
            Message::Attach(link) => self.attach(link),
            Message::Detach(ticket) => self.detach(ticket).await,
            Message::HostChanged => self.observe().await,
            Message::RootExited(id, ticket, result) => {
                if self
                    .active
                    .get(&id)
                    .is_some_and(|pane| pane.ticket == ticket)
                {
                    if let Err(error) = result {
                        self.error(error);
                    }
                    self.close(&id, false).await
                } else {
                    Ok(())
                }
            }
            Message::Quit => unreachable!(),
        };
        if let Err(error) = result {
            self.error(error);
        }
        self.publish();
    }

    fn error(&self, error: io::Error) {
        self.handle.publish(WorkspaceEvent::Error {
            message: error.to_string(),
        });
    }

    async fn declare(&mut self, layout: Layout, panes: Vec<DeclaredPane>) -> io::Result<()> {
        let incoming: HashSet<_> = panes.iter().map(|pane| pane.id.clone()).collect();
        if incoming.contains("") || incoming.len() != panes.len() {
            return Err(io::Error::other("pane IDs must be distinct and nonempty"));
        }
        if incoming
            .iter()
            .any(|id| self.specs.get(id).is_some_and(|spec| spec.dynamic))
        {
            return Err(io::Error::other(
                "a declaration conflicts with a programmatically opened pane",
            ));
        }
        if self.layout != layout {
            self.layout = layout;
            self.embedded_tree = None;
        }
        self.order = panes
            .iter()
            .map(|pane| pane.id.clone())
            .chain(
                self.order
                    .iter()
                    .filter(|id| self.specs.get(*id).is_some_and(|spec| spec.dynamic))
                    .cloned(),
            )
            .collect();
        let removed: Vec<_> = self
            .specs
            .iter()
            .filter(|(id, spec)| !spec.dynamic && !incoming.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        for pane in panes {
            let spec = self.specs.entry(pane.id.clone()).or_insert_with(|| Spec {
                dynamic: false,
                title: String::new(),
                placement: None,
                content: Default::default(),
            });
            spec.title = if pane.title.is_empty() {
                pane.id.clone()
            } else {
                pane.title
            };
            spec.placement = pane.placement;
            if let Some(children) = pane.children {
                spec.content.set(children);
            }
        }
        for id in self.order.clone() {
            if !self.active.contains_key(&id)
                && !self.suppressed.contains(&id)
                && let Err(error) = self.open(&id).await
            {
                self.suppressed.insert(id);
                self.error(error);
            }
        }
        for id in removed {
            if let Err(error) = self.close(&id, false).await {
                self.error(error);
                continue;
            }
            self.specs.remove(&id);
            self.suppressed.remove(&id);
        }
        if !self.opened_any && self.active.is_empty() && !self.order.is_empty() {
            let _ = self.handle.quit();
        }
        Ok(())
    }

    async fn open_dynamic(&mut self, pane: DeclaredPane) -> io::Result<()> {
        if pane.id.is_empty() || self.specs.contains_key(&pane.id) {
            return Err(io::Error::other("pane IDs must be distinct and nonempty"));
        }
        let content = std::sync::Arc::new(PaneContent::default());
        content.set(pane.children.unwrap_or_default());
        self.specs.insert(
            pane.id.clone(),
            Spec {
                dynamic: true,
                title: if pane.title.is_empty() {
                    pane.id.clone()
                } else {
                    pane.title
                },
                placement: pane.placement,
                content,
            },
        );
        self.order.push(pane.id.clone());
        if let Err(error) = self.open(&pane.id).await {
            self.specs.remove(&pane.id);
            self.order.retain(|id| id != &pane.id);
            return Err(error);
        }
        Ok(())
    }

    async fn open(&mut self, id: &str) -> io::Result<()> {
        if self.active.contains_key(id) {
            return Ok(());
        }
        let spec = self
            .specs
            .get(id)
            .ok_or_else(|| io::Error::other(format!("undeclared pane: {id}")))?;
        let first = !self.opened_any;
        let (native_id, borrowed) = match &self.target {
            Target::Embedded => (None, false),
            Target::Rex { rex, .. } if first => (Some(rex.initial_block().into()), true),
            Target::Rex { rex, socket } => {
                let (anchor, placement) = self.placement(spec)?;
                let executable = std::env::current_exe()?;
                let new = rex
                    .split(
                        &anchor,
                        &placement,
                        &spec.title,
                        &executable,
                        socket,
                        self.next_ticket,
                    )
                    .await?;
                (Some(new), false)
            }
        };

        let ticket = if borrowed {
            0
        } else {
            let ticket = self.next_ticket;
            self.next_ticket += 1;
            ticket
        };

        let (surface, backend) = Surface::new();
        let messages = self.handle.messages.clone();
        let pane_id = id.to_owned();
        let handle = self.handle.clone();
        let content = spec.content.clone();
        let root = tokio::task::spawn_local(async move {
            let mut view = element! {
                ContextProvider(value: Context::owned(handle)) { PaneRoot(content: content) }
            };
            let result = view
                .render_loop()
                .fullscreen()
                .ignore_ctrl_c()
                .backend(backend)
                .await;
            let _ = messages.send(Message::RootExited(pane_id, ticket, result));
        });
        self.active.insert(
            id.into(),
            RunningPane {
                ticket,
                native_id,
                borrowed,
                surface,
                root,
                connection: None,
            },
        );
        if self.target.rex().is_none() {
            let hint = spec.placement.clone();
            if hint
                .as_ref()
                .is_none_or(|placement| !self.place_embedded(id, placement, true))
                && let Some(tree) = &mut self.embedded_tree
            {
                tree.append(id, self.layout);
            }
        }
        self.suppressed.remove(id);
        if self.focus.is_none() {
            self.focus = Some(id.into());
        }
        self.opened_any = true;
        self.handle
            .publish(WorkspaceEvent::Opened { id: id.into() });
        if borrowed && let Some(link) = self.early_first.take() {
            self.attach(link)?;
        }
        Ok(())
    }

    fn placement(&self, spec: &Spec) -> io::Result<(String, Placement)> {
        if let Some(placement) = &spec.placement
            && let Some(anchor) = self
                .active
                .get(&placement.anchor)
                .and_then(|pane| pane.native_id.clone())
        {
            return Ok((anchor, placement.clone()));
        }
        let anchor = self
            .order
            .iter()
            .find_map(|id| self.active.get(id).and_then(|pane| pane.native_id.clone()))
            .or_else(|| self.active.values().find_map(|pane| pane.native_id.clone()))
            .ok_or_else(|| io::Error::other("no live Rex anchor for new pane"))?;
        let (direction, percent) = match self.layout {
            Layout::Horizontal => (Direction::Right, 50),
            Layout::Vertical => (Direction::Below, 50),
            Layout::Sidebar if self.active.len() == 1 => (Direction::Right, 33),
            Layout::Sidebar => {
                let sidebar = self
                    .order
                    .iter()
                    .filter_map(|id| self.active.get(id))
                    .next_back()
                    .and_then(|pane| pane.native_id.clone())
                    .unwrap_or(anchor);
                return Ok((sidebar, Placement::new("", Direction::Below, 50)));
            }
        };
        Ok((anchor, Placement::new("", direction, percent)))
    }

    fn place_embedded(&mut self, id: &str, placement: &Placement, opening: bool) -> bool {
        let mut tree = self.embedded_tree.clone().unwrap_or_else(|| {
            let mut ids = self.ordered_active_ids();
            if opening {
                ids.retain(|pane| pane != id);
            }
            embedded::SplitTree::preset(self.layout, &ids)
        });
        if !tree.place(id, placement) {
            return false;
        }
        self.embedded_tree = Some(tree);
        true
    }

    async fn place(&mut self, id: &str, placement: &Placement) -> Result<(), PlacementError> {
        if id == placement.anchor || !(1..=99).contains(&placement.percent) {
            return Err(PlacementError::InvalidPlacement);
        }
        let get_pane = |id: &str| {
            self.active
                .get(id)
                .ok_or_else(|| PlacementError::PaneUnavailable(id.into()))
        };
        let pane = get_pane(id)?;
        let anchor = get_pane(&placement.anchor)?;
        let Some(rex) = self.target.rex() else {
            return if self.place_embedded(id, placement, false) {
                Ok(())
            } else {
                Err(PlacementError::Unsupported(io::Error::other(
                    "embedded split is unavailable",
                )))
            };
        };
        let result = rex
            .place(
                pane.native_id.as_deref().expect("Rex pane has a block ID"),
                anchor
                    .native_id
                    .as_deref()
                    .expect("Rex pane has a block ID"),
                placement,
                &self.managed_blocks(),
            )
            .await;
        if let Err(error) = self.observe().await {
            self.error(error);
        }
        match result {
            Ok(()) => Ok(()),
            Err(_) if !self.active.contains_key(id) => {
                Err(PlacementError::PaneUnavailable(id.into()))
            }
            Err(_) if !self.active.contains_key(&placement.anchor) => {
                Err(PlacementError::PaneUnavailable(placement.anchor.clone()))
            }
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                Err(PlacementError::Unsupported(error))
            }
            Err(error) => Err(PlacementError::Host(error)),
        }
    }

    async fn close(&mut self, id: &str, by_host: bool) -> io::Result<()> {
        let Some(pane) = self.active.get(id) else {
            return Ok(());
        };
        if !by_host
            && !pane.borrowed
            && let (Some(rex), Some(block)) = (self.target.rex(), pane.native_id.as_deref())
        {
            rex.close(block).await?;
        }
        self.active.remove(id);
        if let Some(tree) = &mut self.embedded_tree {
            tree.remove(id);
        }
        if self.specs.get(id).is_some_and(|spec| spec.dynamic) {
            self.specs.remove(id);
            self.order.retain(|entry| entry != id);
        } else {
            self.suppressed.insert(id.into());
        }
        if self.focus.as_deref() == Some(id) {
            self.focus = self
                .order
                .iter()
                .find(|id| self.active.contains_key(*id))
                .cloned();
        }
        self.handle.publish(WorkspaceEvent::Closed {
            id: id.into(),
            by_host,
        });
        Ok(())
    }

    async fn focus(&mut self, id: &str) -> io::Result<()> {
        let pane = self
            .active
            .get(id)
            .ok_or_else(|| io::Error::other(format!("pane is closed: {id}")))?;
        if let (Some(rex), Some(block)) = (self.target.rex(), pane.native_id.as_deref()) {
            rex.focus(block).await?;
        }
        self.focus = Some(id.to_owned());
        Ok(())
    }

    async fn focus_native(&mut self, id: &str) -> io::Result<()> {
        let rex = self
            .target
            .rex()
            .ok_or_else(|| io::Error::other("no native host"))?;
        if !self.inventory.iter().any(|pane| pane.id == id) {
            return Err(io::Error::other(
                "native pane is outside the workspace inventory",
            ));
        }
        rex.focus(id).await
    }

    fn attach(&mut self, link: ClientLink) -> io::Result<()> {
        if link.ticket == 0 && !self.opened_any && self.early_first.is_none() {
            self.early_first = Some(link);
            return Ok(());
        }
        let pane = self
            .active
            .values_mut()
            .find(|pane| {
                pane.ticket == link.ticket && pane.native_id.as_deref() == Some(&link.block)
            })
            .ok_or_else(|| io::Error::other("unexpected Rex pane client"))?;
        if pane
            .connection
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return Err(io::Error::other("pane client is already attached"));
        }
        let messages = self.handle.messages.clone();
        let surface = pane.surface.clone();
        pane.connection = Some(tokio::task::spawn_local(connection::serve(
            link, surface, messages, self.quit,
        )));
        Ok(())
    }

    async fn detach(&mut self, ticket: u64) -> io::Result<()> {
        if let Some(id) = self
            .active
            .iter()
            .find_map(|(id, pane)| (pane.ticket == ticket && pane.borrowed).then(|| id.clone()))
        {
            self.close(&id, true).await?;
        }
        self.observe().await
    }

    async fn observe(&mut self) -> io::Result<()> {
        let Some(rex) = self.target.rex() else {
            return Ok(());
        };
        let (inventory, extent) = match rex.observe(&self.managed_blocks()).await {
            Ok(observation) => observation,
            Err(error) => {
                self.handle.set_extent(None);
                return Err(error);
            }
        };
        self.handle.set_extent(extent);
        self.inventory = inventory
            .into_iter()
            .map(|pane| NativePaneInfo {
                id: pane.id,
                title: pane.title,
                focused: pane.focused,
            })
            .collect();
        let closed: Vec<_> = self
            .active
            .iter()
            .filter_map(|(id, pane)| {
                let block = pane.native_id.as_deref()?;
                (!self.inventory.iter().any(|native| native.id == block)).then(|| id.clone())
            })
            .collect();
        for id in closed {
            self.close(&id, true).await?;
        }
        self.focus = self
            .order
            .iter()
            .find(|id| {
                self.active
                    .get(*id)
                    .and_then(|pane| pane.native_id.as_deref())
                    .is_some_and(|block| {
                        self.inventory
                            .iter()
                            .any(|native| native.id == block && native.focused)
                    })
            })
            .cloned();
        Ok(())
    }

    fn managed_blocks(&self) -> Vec<&str> {
        self.active
            .values()
            .filter_map(|pane| pane.native_id.as_deref())
            .collect()
    }

    fn ordered_active_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .order
            .iter()
            .filter(|id| self.active.contains_key(*id))
            .cloned()
            .collect();
        ids.extend(
            self.active
                .keys()
                .filter(|id| !self.order.contains(*id))
                .cloned(),
        );
        ids
    }

    fn publish(&self) {
        let ids = self.ordered_active_ids();
        let panes = ids
            .iter()
            .filter_map(|id| {
                let pane = self.active.get(id)?;
                Some(PaneInfo {
                    id: id.clone(),
                    title: self.specs.get(id)?.title.clone(),
                    native_id: pane.native_id.clone(),
                    focused: self.focus.as_ref() == Some(id),
                })
            })
            .collect();
        let snapshot = WorkspaceSnapshot {
            panes,
            native_panes: self.inventory.clone(),
        };
        let previous = self.handle.snapshot.get();
        if self.target.rex().is_none()
            && (snapshot != previous
                || self.scene.borrow().layout != self.layout
                || self.scene.borrow().tree != self.embedded_tree)
        {
            self.scene.send_replace(Scene {
                layout: self.layout,
                panes: ids
                    .into_iter()
                    .map(|id| {
                        let surface = self.active[&id].surface.clone();
                        (id, surface)
                    })
                    .collect(),
                focus: self.focus.clone(),
                tree: self.embedded_tree.clone(),
            });
        }
        if snapshot != previous {
            self.handle.snapshot.set(snapshot);
        }
    }

    fn run_floating_terminal(
        &mut self,
        title: String,
        bounds: [f64; 4],
        command: Command,
        mut reply: oneshot::Sender<io::Result<()>>,
    ) {
        let anchor = self
            .focus
            .as_ref()
            .and_then(|id| self.active.get(id))
            .or_else(|| self.order.iter().find_map(|id| self.active.get(id)))
            .and_then(|pane| pane.native_id.clone());
        let (Some(rex), Some(anchor)) = (self.target.rex().cloned(), anchor) else {
            let _ = reply.send(Err(io::Error::new(
                io::ErrorKind::NotFound,
                "workspace has no live pane for the floating terminal",
            )));
            return;
        };
        while self.floating_tasks.try_join_next().is_some() {}
        let mut shutdown = self.floating_shutdown.subscribe();
        self.floating_tasks.spawn(async move {
            if reply.is_closed() || *shutdown.borrow() {
                return;
            }
            let block = match rex
                .open_floating_terminal(&anchor, &title, bounds, &command)
                .await
            {
                Ok(block) => block,
                Err(error) => {
                    let _ = reply.send(Err(error));
                    return;
                }
            };
            let result = tokio::select! {
                result = rex.wait_for_terminal(&block) => result,
                _ = reply.closed() => Err(io::Error::other("floating terminal cancelled")),
                _ = shutdown.changed() => Err(io::Error::other("workspace has stopped")),
            };
            let close = rex.close(&block).await;
            let _ = reply.send(result.and(close));
        });
    }

    async fn shutdown(&mut self) {
        self.floating_shutdown.send_replace(true);
        while self.floating_tasks.join_next().await.is_some() {}
        let ids: Vec<_> = self.active.keys().cloned().collect();
        for id in ids {
            if let Err(error) = self.close(&id, false).await {
                self.error(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::task::LocalSet;

    fn controller() -> Controller {
        let handle = WorkspaceHandle {
            messages: mpsc::unbounded_channel().0,
            snapshot: Shared::new(WorkspaceSnapshot::default()),
            extent: Shared::new(None),
            events: broadcast::channel(16).0,
            floating_terminal: false,
        };
        Controller::new(
            Target::Embedded,
            handle,
            watch::channel(Scene::default()).0,
            QuitPolicy::HostShortcut,
        )
    }

    fn pane(id: &str) -> DeclaredPane {
        DeclaredPane {
            id: id.into(),
            title: id.into(),
            placement: None,
            children: Some(vec![element!(Text(content: id.to_string())).into_any()]),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn reconciles_replacement_and_respects_host_closure() -> io::Result<()> {
        LocalSet::new()
            .run_until(async {
                let mut workspace = controller();
                workspace
                    .declare(Layout::Horizontal, vec![pane("editor"), pane("preview")])
                    .await?;
                let editor = workspace.active["editor"].ticket;

                workspace.close("preview", true).await?;
                workspace
                    .declare(Layout::Vertical, vec![pane("editor"), pane("preview")])
                    .await?;
                assert!(!workspace.active.contains_key("preview"));
                assert_eq!(workspace.active["editor"].ticket, editor);

                workspace.open("preview").await?;
                assert!(workspace.active.contains_key("preview"));
                workspace
                    .declare(Layout::Sidebar, vec![pane("help")])
                    .await?;
                assert_eq!(workspace.active.keys().collect::<Vec<_>>(), ["help"]);
                assert_eq!(workspace.focus.as_deref(), Some("help"));
                Ok(())
            })
            .await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn placement_acknowledges_scene_changes_and_preserves_live_panes() -> io::Result<()> {
        LocalSet::new()
            .run_until(async {
                let mut workspace = controller();
                let (send, mut inbox) = mpsc::unbounded_channel();
                workspace.handle.messages = send;
                let handle = workspace.handle.clone();
                let mut scene = workspace.scene.subscribe();
                workspace
                    .declare(Layout::Horizontal, vec![pane("editor"), pane("preview")])
                    .await?;
                workspace.focus("preview").await?;
                workspace.publish();
                let editor = workspace.active["editor"].ticket;
                let preview = workspace.active["preview"].ticket;
                let _ = scene.borrow_and_update();

                let placement = Placement::new("editor", Direction::Below, 60);
                let (result, ()) =
                    tokio::join!(handle.place("preview", placement.clone()), async {
                        workspace.process(inbox.recv().await.unwrap()).await
                    });
                result.map_err(io::Error::other)?;
                assert!(scene.has_changed().unwrap());
                let tree = scene.borrow_and_update().tree.clone().unwrap();

                workspace
                    .place("preview", &placement)
                    .await
                    .map_err(io::Error::other)?;
                workspace
                    .declare(Layout::Horizontal, vec![pane("editor"), pane("preview")])
                    .await?;
                workspace.publish();
                assert!(!scene.has_changed().unwrap());
                assert_eq!(scene.borrow().tree.as_ref(), Some(&tree));
                assert_eq!(workspace.active["editor"].ticket, editor);
                assert_eq!(workspace.active["preview"].ticket, preview);
                assert_eq!(workspace.focus.as_deref(), Some("preview"));
                assert!(matches!(
                    workspace
                        .place("preview", &Placement::new("missing", Direction::Right, 50))
                        .await,
                    Err(PlacementError::PaneUnavailable(id)) if id == "missing"
                ));
                assert!(matches!(
                    workspace
                        .place("preview", &Placement::new("preview", Direction::Right, 50))
                        .await,
                    Err(PlacementError::InvalidPlacement)
                ));
                Ok(())
            })
            .await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn programmatic_panes_are_unique_and_survive_declaration_updates() -> io::Result<()> {
        LocalSet::new()
            .run_until(async {
                let mut workspace = controller();
                workspace
                    .declare(Layout::Horizontal, vec![pane("editor")])
                    .await?;
                workspace.open_dynamic(pane("help")).await?;
                assert!(workspace.open_dynamic(pane("help")).await.is_err());
                assert!(
                    workspace
                        .declare(Layout::Horizontal, vec![pane("help")])
                        .await
                        .is_err()
                );

                let help = workspace.active["help"].ticket;
                workspace
                    .declare(Layout::Horizontal, vec![pane("editor")])
                    .await?;
                assert_eq!(workspace.active["help"].ticket, help);
                workspace.close("help", false).await?;
                assert!(!workspace.specs.contains_key("help"));
                assert!(workspace.open("help").await.is_err());
                assert!(
                    workspace
                        .declare(Layout::Horizontal, vec![pane(""), pane("editor")])
                        .await
                        .is_err()
                );
                assert!(workspace.active.contains_key("editor"));
                Ok(())
            })
            .await
    }
}
