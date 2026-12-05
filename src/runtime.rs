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
