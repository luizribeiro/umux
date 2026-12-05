use super::{MIN_COLUMNS, MIN_ROWS, Rect};
use crate::runtime::{Direction, Layout, Placement};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SplitTree(Option<Node>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Axis {
    Columns,
    Rows,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Node {
    Pane(String),
    Split {
        axis: Axis,
        first_percent: u8,
        first: Box<Self>,
        second: Box<Self>,
    },
}

impl SplitTree {
    pub(crate) fn preset(layout: Layout, ids: &[String]) -> Self {
        Self(match (layout, ids) {
            (Layout::Horizontal, _) => Node::balanced(ids, Axis::Columns),
            (Layout::Vertical, _) => Node::balanced(ids, Axis::Rows),
            (Layout::Sidebar, [main, sidebar @ ..]) if !sidebar.is_empty() => Some(Node::split(
                Axis::Columns,
                67,
                Node::Pane(main.clone()),
                Node::balanced(sidebar, Axis::Rows).unwrap(),
            )),
            (Layout::Sidebar, _) => Node::balanced(ids, Axis::Columns),
        })
    }

    pub(crate) fn place(&mut self, pane: &str, placement: &Placement) -> bool {
        if pane == placement.anchor
            || !(1..100).contains(&placement.percent)
            || !self
                .0
                .as_ref()
                .is_some_and(|node| node.contains(&placement.anchor))
        {
            return false;
        }

        self.remove(pane);
        self.0.as_mut().unwrap().insert(pane, placement)
    }

    pub(crate) fn remove(&mut self, pane: &str) {
        self.0 = self.0.take().and_then(|node| node.without(pane));
    }

    pub(crate) fn append(&mut self, pane: &str, layout: Layout) {
        let Some(root) = &self.0 else {
            self.0 = Some(Node::Pane(pane.to_owned()));
            return;
        };
        let (direction, percent) = match (layout, root) {
            (Layout::Horizontal, _) => (Direction::Right, 50),
            (Layout::Sidebar, Node::Pane(_)) => (Direction::Right, 33),
            (Layout::Vertical | Layout::Sidebar, _) => (Direction::Below, 50),
        };
        let placement = Placement::new(root.last_pane(), direction, percent);
        self.place(pane, &placement);
    }

    pub(super) fn layout(&self, rect: Rect, mut visit: impl FnMut(&str, Rect)) {
        if let Some(node) = &self.0 {
            let (columns, rows) = node.minimum();
            if usize::from(rect.width) >= columns && usize::from(rect.height) >= rows {
                node.layout(rect, &mut visit);
            }
        }
    }
}

impl Node {
    fn split(axis: Axis, first_percent: u8, first: Self, second: Self) -> Self {
        Self::Split {
            axis,
            first_percent,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    fn balanced(ids: &[String], axis: Axis) -> Option<Self> {
        match ids {
            [] => None,
            [pane] => Some(Self::Pane(pane.clone())),
            _ => {
                let (first, second) = ids.split_at(ids.len().div_ceil(2));
                Some(Self::split(
                    axis,
                    (first.len() * 100 / ids.len()) as u8,
                    Self::balanced(first, axis).unwrap(),
                    Self::balanced(second, axis).unwrap(),
                ))
            }
        }
    }

    fn last_pane(&self) -> &str {
        match self {
            Self::Pane(id) => id,
            Self::Split { second, .. } => second.last_pane(),
        }
    }

    fn contains(&self, pane: &str) -> bool {
        match self {
            Self::Pane(id) => id == pane,
            Self::Split { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    fn without(self, pane: &str) -> Option<Self> {
        match self {
            Self::Pane(id) => (id != pane).then_some(Self::Pane(id)),
            Self::Split {
                axis,
                first_percent,
                first,
                second,
            } => match (first.without(pane), second.without(pane)) {
                (Some(first), Some(second)) => {
                    Some(Self::split(axis, first_percent, first, second))
                }
                (remaining, None) | (None, remaining) => remaining,
            },
        }
    }

    fn insert(&mut self, pane: &str, placement: &Placement) -> bool {
        match self {
            Self::Pane(id) if *id == placement.anchor => {
                let anchor = Self::Pane(placement.anchor.clone());
                let pane = Self::Pane(pane.to_owned());
                let percent = placement.percent;
                *self = match placement.direction {
                    Direction::Left => Self::split(Axis::Columns, percent, pane, anchor),
                    Direction::Right => Self::split(Axis::Columns, 100 - percent, anchor, pane),
                    Direction::Above => Self::split(Axis::Rows, percent, pane, anchor),
                    Direction::Below => Self::split(Axis::Rows, 100 - percent, anchor, pane),
                };
                true
            }
            Self::Pane(_) => false,
            Self::Split { first, second, .. } => {
                first.insert(pane, placement) || second.insert(pane, placement)
            }
        }
    }

    fn minimum(&self) -> (usize, usize) {
        match self {
            Self::Pane(_) => (usize::from(MIN_COLUMNS), usize::from(MIN_ROWS)),
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let (first_columns, first_rows) = first.minimum();
                let (second_columns, second_rows) = second.minimum();
                match axis {
                    Axis::Columns => (
                        first_columns + second_columns + 1,
                        first_rows.max(second_rows),
                    ),
                    Axis::Rows => (
                        first_columns.max(second_columns),
                        first_rows + second_rows + 1,
                    ),
                }
            }
        }
    }

    fn layout(&self, rect: Rect, visit: &mut impl FnMut(&str, Rect)) {
        let Self::Split {
            axis,
            first_percent,
            first,
            second,
        } = self
        else {
            visit(self.last_pane(), rect);
            return;
        };

        let (first_columns, first_rows) = first.minimum();
        let (second_columns, second_rows) = second.minimum();
        let (first_rect, second_rect) = match axis {
            Axis::Columns => {
                let available = rect.width - 1;
                let width = fit(available, *first_percent, first_columns, second_columns);
                (
                    Rect { width, ..rect },
                    Rect {
                        x: rect.x + width + 1,
                        width: available - width,
                        ..rect
                    },
                )
            }
            Axis::Rows => {
                let available = rect.height - 1;
                let height = fit(available, *first_percent, first_rows, second_rows);
                (
                    Rect { height, ..rect },
                    Rect {
                        y: rect.y + height + 1,
                        height: available - height,
                        ..rect
                    },
                )
            }
        };
        first.layout(first_rect, visit);
        second.layout(second_rect, visit);
    }
}

fn fit(available: u16, first_percent: u8, first_min: usize, second_min: usize) -> u16 {
    let first = ((u32::from(available) * u32::from(first_percent) + 50) / 100) as u16;
    first.clamp(first_min as u16, available - second_min as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangles(tree: &SplitTree, width: u16, height: u16) -> Vec<(String, Rect)> {
        let mut rectangles = Vec::new();
        tree.layout(Rect::full((width, height)), |pane, rect| {
            rectangles.push((pane.to_owned(), rect));
        });
        rectangles
    }

    #[test]
    fn moving_a_leaf_preserves_unrelated_panes_and_identical_requests() {
        let ids = ["editor".into(), "preview".into(), "notes".into()];
        let mut tree = SplitTree::preset(Layout::Sidebar, &ids);
        let original = rectangles(&tree, 100, 21);
        let placement = Placement::new("notes", Direction::Above, 60);

        assert!(tree.place("preview", &placement));
        let moved = rectangles(&tree, 100, 21);
        assert_eq!(moved[0], original[0]);
        assert_eq!((moved[1].1.y, moved[1].1.height), (0, 12));
        assert_eq!((moved[2].1.y, moved[2].1.height), (13, 8));
        let snapshot = tree.clone();
        assert!(tree.place("preview", &placement));
        assert_eq!(tree, snapshot);

        for invalid in [
            Placement::new("preview", Direction::Below, 50),
            Placement::new("missing", Direction::Below, 50),
            Placement::new("notes", Direction::Below, 100),
        ] {
            assert!(!tree.place("preview", &invalid));
            assert_eq!(tree, snapshot);
        }
    }

    #[test]
    fn opening_into_a_custom_layout_and_removing_panes_collapse_branches() {
        let mut tree = SplitTree::preset(Layout::Vertical, &[]);
        tree.append("editor", Layout::Vertical);
        assert!(tree.place("preview", &Placement::new("editor", Direction::Right, 10)));
        assert_eq!(rectangles(&tree, 50, 13)[1].1.width, MIN_COLUMNS);

        tree.append("notes", Layout::Vertical);
        let with_notes = rectangles(&tree, 50, 13);
        assert_eq!(with_notes.len(), 3);
        assert_eq!((with_notes[2].1.x, with_notes[2].1.y), (32, 7));

        tree.remove("editor");
        let sidebar = rectangles(&tree, 50, 13);
        assert_eq!(sidebar.len(), 2);
        assert_eq!(
            sidebar[0].1,
            Rect {
                height: 6,
                ..Rect::full((50, 13))
            }
        );

        tree.remove("notes");
        assert_eq!(
            rectangles(&tree, 50, 13),
            [("preview".into(), Rect::full((50, 13)))]
        );
        tree.remove("preview");
        assert!(rectangles(&tree, 50, 13).is_empty());
    }
}
