use std::io;

use serde::Serialize;
use serde_json::json;

use super::layout::{Axis, Layout};
use super::{CommandFailure, Rex, missing_target, output};
use crate::runtime::{Direction, Placement};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Side {
    Before,
    After,
}

enum Action<'a> {
    Move,
    Resize { before: &'a str, after: &'a str },
    Satisfied,
}

impl Rex {
    pub(crate) async fn place(
        &self,
        block: &str,
        anchor: &str,
        placement: &Placement,
        managed: &[&str],
    ) -> io::Result<()> {
        if block == anchor || !(1..100).contains(&placement.percent) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Rex placement requires distinct panes and a percentage between 1 and 99",
            ));
        }
        if !managed.contains(&block) || !managed.contains(&anchor) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Rex placement requires two managed panes",
            ));
        }
        let view = self.view().await?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Rex workspace session closed")
        })?;
        for id in [block, anchor] {
            if !view
                .windows()
                .any(|window| window.blocks().any(|block| block.block_id == id))
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Rex pane {id} no longer exists in the workspace session"),
                ));
            }
        }
        let (_, region) = view
            .managed_region(managed)
            .filter(|(window, _)| !window.zoomed())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Rex placement requires one unzoomed tiled region of app-managed panes",
                )
            })?;
        let (axis, side, ratio) = split_args(placement);
        let (method, args) = match action(region, block, anchor, axis, side, ratio) {
            Action::Satisfied => return Ok(()),
            Action::Resize { before, after } => (
                "session.resize_pane",
                json!({"before_block_id": before, "after_block_id": after,
                    "direction": axis, "ratio": ratio}),
            ),
            Action::Move => (
                "session.move_block",
                json!({"block_id": block, "anchor_block_id": anchor, "side": side,
                    "direction": axis, "ratio": ratio}),
            ),
        };
        let mut command = self.command();
        command.args([
            "api",
            "call",
            "-s",
            &self.session,
            method,
            &args.to_string(),
        ]);
        output(command)
            .await
            .map(|_| ())
            .map_err(|error| placement_failure(error, &self.session))
    }
}

fn split_args(placement: &Placement) -> (Axis, Side, f64) {
    let (axis, side) = match placement.direction {
        Direction::Left => (Axis::Horizontal, Side::Before),
        Direction::Right => (Axis::Horizontal, Side::After),
        Direction::Above => (Axis::Vertical, Side::Before),
        Direction::Below => (Axis::Vertical, Side::After),
    };
    let ratio = match side {
        Side::Before => placement.percent,
        Side::After => 100 - placement.percent,
    };
    (axis, side, f64::from(ratio) / 100.0)
}

fn action<'a>(
    region: &Layout,
    block: &'a str,
    anchor: &'a str,
    axis: Axis,
    side: Side,
    ratio: f64,
) -> Action<'a> {
    let Some(split) = sibling_split(region, block, anchor) else {
        return Action::Move;
    };
    let (before, after) = match side {
        Side::Before => (block, anchor),
        Side::After => (anchor, block),
    };
    if split.direction != axis
        || split.before.pane() != Some(before)
        || split.after.pane() != Some(after)
    {
        return Action::Move;
    }
    if (split.ratio - ratio).abs() <= 1e-6 {
        return Action::Satisfied;
    }
    Action::Resize { before, after }
}

fn sibling_split<'a>(
    region: &'a Layout,
    block: &str,
    anchor: &str,
) -> Option<&'a super::layout::Split> {
    let Layout::Branch { split } = region else {
        return None;
    };
    let pair = [split.before.pane(), split.after.pane()];
    if pair.contains(&Some(block)) && pair.contains(&Some(anchor)) {
        return Some(split);
    }
    sibling_split(&split.before, block, anchor)
        .or_else(|| sibling_split(&split.after, block, anchor))
}

fn placement_failure(error: io::Error, session: &str) -> io::Error {
    let code = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<CommandFailure>())
        .and_then(|failure| failure.diagnostic.rsplit_once(" code="))
        .and_then(|(_, code)| code.strip_suffix(')'));
    let kind = match code {
        Some("method_not_found" | "unsupported") => io::ErrorKind::Unsupported,
        Some("not_found" | "session_not_found") => io::ErrorKind::NotFound,
        Some("bad_request") => io::ErrorKind::InvalidInput,
        _ if missing_target(&error, "session", session) => io::ErrorKind::NotFound,
        _ => return error,
    };
    io::Error::new(kind, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rex::decode;

    #[test]
    fn placement_updates_the_border_only_when_order_and_direction_match() {
        let layout = decode(
            br#"{"split":{"direction":"horizontal","ratio":0.42000000000000004,
                "before":{"block_id":"editor"},"after":{"block_id":"preview"}}}"#,
        )
        .unwrap();
        let plan = |direction, percentage| {
            let (axis, side, ratio) = split_args(&Placement::new("editor", direction, percentage));
            action(&layout, "preview", "editor", axis, side, ratio)
        };
        assert!(matches!(plan(Direction::Right, 58), Action::Satisfied));
        assert!(matches!(
            plan(Direction::Right, 46),
            Action::Resize {
                before: "editor",
                after: "preview"
            }
        ));
        assert!(matches!(plan(Direction::Left, 42), Action::Move));
        assert!(matches!(plan(Direction::Below, 58), Action::Move));
    }
}
