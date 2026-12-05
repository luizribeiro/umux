//! Component-based workspaces for iocraft, hosted by Rex or a single terminal.

mod component;
mod connection;
mod embedded;
mod rex;
mod runtime;
mod surface;
mod terminal;

pub use component::{
    Pane, PaneChildren, PaneProps, Shared, Workspace, WorkspaceProps, use_shared, use_workspace,
};
pub use connection::{Launch, bootstrap};
pub use runtime::{
    Direction, Host, Layout, NativePaneInfo, PaneInfo, Placement, PlacementError, QuitPolicy,
    TerminalSize, WorkspaceEvent, WorkspaceExt, WorkspaceExtent, WorkspaceHandle,
    WorkspaceSnapshot, run, run_with_host,
};
