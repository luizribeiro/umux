use std::collections::HashMap;
use std::io;

use serde::Deserialize;

use super::layout::{Axis, Layout};
use super::{NativePane, Rex, decode, output};
use crate::runtime::{TerminalSize, WorkspaceExtent};

#[derive(Debug, Deserialize, PartialEq)]
struct Grid {
    columns: u16,
    rows: u16,
    cell_width_px: u16,
    cell_height_px: u16,
    owner: Option<String>,
}

impl Grid {
    fn size(&self) -> Option<TerminalSize> {
        (self.columns != 0 && self.rows != 0 && self.cell_width_px != 0 && self.cell_height_px != 0)
            .then_some(TerminalSize {
                columns: self.columns,
                rows: self.rows,
            })
    }

    fn compatible(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.cell_width_px == other.cell_width_px
            && self.cell_height_px == other.cell_height_px
    }
}

impl Rex {
    pub(crate) async fn observe(
        &self,
        managed: &[&str],
    ) -> io::Result<(Vec<NativePane>, Option<WorkspaceExtent>)> {
        let Some(view) = self.view().await? else {
            return Ok((Vec::new(), None));
        };
        let launch = [self.initial_block()];
        let managed = if managed.is_empty() { &launch } else { managed };
        let Some((window, layout)) = view.managed_region(managed) else {
            return Ok((view.inventory(&self.initial_window), None));
        };
        let Some(revision) = view.revision.filter(|_| !window.zoomed()) else {
            return Ok((view.inventory(&self.initial_window), None));
        };
        let Some(grids) = self.grids(managed).await else {
            return Ok((view.inventory(&self.initial_window), None));
        };
        let settled = self.grids(managed).await.as_ref() == Some(&grids);
        match self.view().await {
            Ok(Some(latest)) => {
                let extent = (settled && latest.revision == Some(revision))
                    .then(|| extent(layout, &grids))
                    .flatten();
                Ok((latest.inventory(&self.initial_window), extent))
            }
            Ok(None) => Ok((Vec::new(), None)),
            Err(_) => Ok((view.inventory(&self.initial_window), None)),
        }
    }

    async fn grids<'a>(&self, blocks: &[&'a str]) -> Option<HashMap<&'a str, Grid>> {
        let grids = futures::future::join_all(blocks.iter().map(|&block| self.grid(block))).await;
        blocks
            .iter()
            .copied()
            .zip(grids)
            .map(|(block, grid)| grid.map(|grid| (block, grid)))
            .collect()
    }

    async fn grid(&self, block: &str) -> Option<Grid> {
        let mut command = self.command();
        command.args(["block", "call", "-s", &self.session, "-b", block, "size"]);
        decode(&output(command).await.ok()?).ok()
    }
}

fn extent(layout: &Layout, grids: &HashMap<&str, Grid>) -> Option<WorkspaceExtent> {
    let baseline = grids.values().next()?;
    if !grids.values().all(|grid| baseline.compatible(grid)) {
        return None;
    }
    let size = fold(layout, grids)?;
    Some(match layout {
        Layout::Pane { .. } => WorkspaceExtent::Measured(size),
        Layout::Branch { .. } => WorkspaceExtent::Estimated(size),
    })
}

fn fold(layout: &Layout, grids: &HashMap<&str, Grid>) -> Option<TerminalSize> {
    match layout {
        Layout::Pane { block_id } => grids.get(block_id.as_str())?.size(),
        Layout::Branch { split } => {
            let before = fold(&split.before, grids)?;
            let after = fold(&split.after, grids)?;
            // Rex describes dividers in normalized coordinates without a thickness in cells.
            match split.direction {
                Axis::Horizontal => Some(TerminalSize {
                    columns: before.columns.checked_add(after.columns)?,
                    rows: cross_axis(before.rows, after.rows)?,
                }),
                Axis::Vertical => Some(TerminalSize {
                    columns: cross_axis(before.columns, after.columns)?,
                    rows: before.rows.checked_add(after.rows)?,
                }),
                Axis::Unknown => None,
            }
        }
    }
}

fn cross_axis(before: u16, after: u16) -> Option<u16> {
    // A larger gap can mean that one pane is still sized for the preceding layout.
    (before.abs_diff(after) <= 2).then_some(before.max(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: &[u8] = br#"{"split":{"direction":"horizontal","ratio":0.4,
        "before":{"block_id":"editor"},
        "after":{"split":{"direction":"vertical","ratio":0.5,
            "before":{"block_id":"preview"},"after":{"block_id":"notes"}}}}}"#;

    fn sample(columns: u16, rows: u16) -> Grid {
        Grid {
            columns,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
            owner: Some("client:native".into()),
        }
    }

    #[test]
    fn combines_laid_out_terminal_grids() {
        let layout = decode(LAYOUT).unwrap();
        let grids = HashMap::from([
            ("editor", sample(47, 34)),
            ("preview", sample(61, 16)),
            ("notes", sample(60, 17)),
        ]);
        assert_eq!(
            extent(&layout, &grids),
            Some(WorkspaceExtent::Estimated(TerminalSize {
                columns: 108,
                rows: 34
            }))
        );
        assert_eq!(
            extent(&decode(br#"{"block_id":"editor"}"#).unwrap(), &grids),
            Some(WorkspaceExtent::Measured(TerminalSize {
                columns: 47,
                rows: 34
            }))
        );
    }

    #[test]
    fn skips_missing_and_incompatible_grids() {
        let layout = decode(LAYOUT).unwrap();
        let mut grids = HashMap::from([("editor", sample(47, 34)), ("preview", sample(61, 16))]);
        assert_eq!(extent(&layout, &grids), None);
        grids.insert("notes", sample(12, 17));
        assert_eq!(extent(&layout, &grids), None);
        grids.insert("notes", sample(61, 17));
        grids.get_mut("notes").unwrap().owner = None;
        assert_eq!(extent(&layout, &grids), None);
        let notes = grids.get_mut("notes").unwrap();
        notes.owner = Some("client:native".into());
        notes.cell_width_px = 9;
        assert_eq!(extent(&layout, &grids), None);
    }
}
