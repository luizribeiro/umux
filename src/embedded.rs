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
    fn split_axes_fill_the_screen_and_fall_back_to_the_focused_pane() {
        let horizontal = placements(Layout::Horizontal, (80, 24), 2, 0);
        assert_eq!(horizontal[0].1.width, 40);
        assert_eq!(horizontal[1].1.x, 41);
        assert_eq!(horizontal[1].1.width, 39);
        let vertical = placements(Layout::Vertical, (80, 24), 2, 0);
        assert_eq!(vertical[0].1.height, 12);
        assert_eq!(vertical[1].1.y, 13);
        assert_eq!(vertical[1].1.height, 11);
        assert_eq!(placements(Layout::Horizontal, (15, 24), 2, 1)[0].0, 1);
        assert!(placements(Layout::Horizontal, (80, 24), 0, 0).is_empty());
    }
}
