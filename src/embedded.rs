use crate::{runtime::Layout, surface::Size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}

const MIN_COLUMNS: u16 = 18;
const MIN_ROWS: u16 = 4;

fn split(length: u16, count: usize, minimum: u16) -> Option<impl Iterator<Item = (u16, u16)>> {
    let count = u16::try_from(count).ok().filter(|&count| count > 0)?;
    let content = length.checked_sub(count - 1)?;
    let each = content / count;
    let remainder = content % count;
    (each >= minimum).then(|| {
        (0..count).scan(0u16, move |offset, index| {
            let size = each + u16::from(index < remainder);
            let position = *offset;
            *offset = offset.saturating_add(size).saturating_add(1);
            Some((position, size))
        })
    })
}

fn placements(
    layout: Layout,
    (width, height): Size,
    count: usize,
    focus: usize,
) -> Vec<(usize, Rect)> {
    let full = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    if count == 0 || width == 0 || height == 0 {
        return Vec::new();
    }

    let rects: Option<Vec<Rect>> = match layout {
        Layout::Horizontal if height >= MIN_ROWS => split(width, count, MIN_COLUMNS)
            .map(|parts| parts.map(|(x, width)| Rect { x, width, ..full }).collect()),
        Layout::Vertical if width >= MIN_COLUMNS => split(height, count, MIN_ROWS).map(|parts| {
            parts
                .map(|(y, height)| Rect { y, height, ..full })
                .collect()
        }),
        Layout::Sidebar if width > 2 * MIN_COLUMNS && count > 1 => {
            let sidebar = (width / 3).clamp(MIN_COLUMNS, width - MIN_COLUMNS - 1);
            let main = width - sidebar - 1;
            split(height, count - 1, MIN_ROWS).map(|parts| {
                std::iter::once(Rect {
                    width: main,
                    ..full
                })
                .chain(parts.map(|(y, height)| Rect {
                    x: main + 1,
                    y,
                    width: sidebar,
                    height,
                }))
                .collect()
            })
        }
        _ => None,
    };

    match rects {
        Some(rects) => rects.into_iter().enumerate().collect(),
        None => vec![(focus.min(count - 1), full)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_use_available_cells_without_overlap() {
        let cases = [
            (
                Layout::Horizontal,
                vec![(0, 0, 34, 22), (35, 0, 33, 22), (69, 0, 33, 22)],
            ),
            (
                Layout::Vertical,
                vec![(0, 0, 102, 7), (0, 8, 102, 7), (0, 16, 102, 6)],
            ),
            (
                Layout::Sidebar,
                vec![(0, 0, 67, 22), (68, 0, 34, 11), (68, 12, 34, 10)],
            ),
        ];
        for (layout, expected) in cases {
            let actual = placements(layout, (102, 22), 3, 0)
                .into_iter()
                .map(|(_, rect)| (rect.x, rect.y, rect.width, rect.height))
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        }

        assert!(placements(Layout::Sidebar, (102, 22), 0, 0).is_empty());
        assert_eq!(placements(Layout::Sidebar, (102, 22), 1, 0)[0].1.width, 102);
    }

    #[test]
    fn narrow_layout_uses_entire_terminal_for_focused_pane() {
        for layout in [Layout::Horizontal, Layout::Vertical, Layout::Sidebar] {
            let areas = placements(layout, (14, 8), 3, 2);
            assert_eq!(
                areas,
                vec![(
                    2,
                    Rect {
                        x: 0,
                        y: 0,
                        width: 14,
                        height: 8
                    }
                )]
            );
        }
        assert!(placements(Layout::Vertical, (14, 0), 1, 0).is_empty());
    }
}
