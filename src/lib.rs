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
pub use runtime::{
    Direction, Host, Layout, NativePaneInfo, PaneInfo, Placement, QuitPolicy, WorkspaceEvent,
    WorkspaceExt, WorkspaceHandle, WorkspaceSnapshot, run, run_with_host,
};
