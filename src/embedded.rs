use std::{io, sync::Arc, time::Duration};

use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use futures::{StreamExt, stream::SelectAll};
use iocraft::{Canvas, CanvasTextStyle, Color};
use tokio::{
    sync::{mpsc, watch},
    time,
};
use tokio_stream::wrappers::WatchStream;

use crate::{
    runtime::{Layout, Message, QuitPolicy, TerminalSize, WorkspaceExtent},
    surface::{Size, Surface},
    terminal::{Terminal, draw, host_quit, to_iocraft},
};

mod tree;

pub(crate) use tree::SplitTree;

#[derive(Clone, Default)]
pub(crate) struct Scene {
    pub layout: Layout,
    pub panes: Vec<(String, Surface)>,
    pub focus: Option<String>,
    pub tree: Option<SplitTree>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}

impl Rect {
    fn full((width, height): Size) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }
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
    let full = Rect::full((width, height));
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

fn paint_pane(scene: &mut Canvas, pane: &Canvas, rect: Rect) {
    let x = rect.x as isize;
    let y = rect.y as isize;
    let (width, height) = (usize::from(rect.width), usize::from(rect.height));
    let mut view = scene.subview_mut(x, y, x, y, width, height);
    for row in 0..pane.height().min(height) {
        for column in 0..pane.width().min(width) {
            let Some(cell) = pane.cell(column, row) else {
                continue;
            };
            let (x, y) = (column as isize, row as isize);
            if let Some(color) = cell.background_color {
                view.set_background_color(x, y, 1, 1, color);
            }
            if let Some(link) = &cell.hyperlink {
                view.set_hyperlink(x, y, 1, 1, Some(link.clone()));
            }
            if let (Some(text), Some(style)) = (cell.text(), cell.text_style()) {
                view.set_text(x, y, text, *style);
            }
        }
    }
}

fn paint_separators(canvas: &mut Canvas, rect: Rect, size: Size) {
    let (width, height) = (usize::from(size.0), usize::from(size.1));
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    let mut style = CanvasTextStyle::default();
    style.color = Some(Color::DarkGrey);
    let mut view = canvas.subview_mut(0, 0, 0, 0, width, height);
    if right < size.0 {
        for row in rect.y..bottom {
            view.set_text(right as isize, row as isize, "│", style);
        }
    }
    if bottom < size.1 {
        let line = "─".repeat(usize::from(rect.width));
        view.set_text(rect.x as isize, bottom as isize, &line, style);
    }
}

impl Scene {
    fn focused(&self) -> usize {
        self.panes
            .iter()
            .position(|(id, _)| Some(id) == self.focus.as_ref())
            .unwrap_or(0)
    }

    fn focus_index(&mut self, index: usize, messages: &mpsc::UnboundedSender<Message>) {
        if let Some((id, _)) = self.panes.get(index)
            && self.focus.as_ref() != Some(id)
        {
            self.focus = Some(id.clone());
            let _ = messages.send(Message::Focus(id.clone()));
        }
    }

    fn areas(&self, size: Size) -> Vec<(usize, Rect)> {
        let Some(tree) = &self.tree else {
            return placements(self.layout, size, self.panes.len(), self.focused());
        };
        if self.panes.is_empty() || size.0 == 0 || size.1 == 0 {
            return Vec::new();
        }

        let full = Rect::full(size);
        let mut areas = Vec::new();
        tree.layout(full, |pane, rect| {
            if let Some(index) = self.panes.iter().position(|(id, _)| id == pane) {
                areas.push((index, rect));
            }
        });
        if areas.len() == self.panes.len() {
            areas
        } else {
            vec![(self.focused(), full)]
        }
    }

    fn resize(&self, areas: &[(usize, Rect)]) {
        for &(index, rect) in areas {
            self.panes[index].1.resize((rect.width, rect.height));
        }
    }

    fn paint(&self, areas: &[(usize, Rect)], size: Size) -> Canvas {
        let mut canvas = Canvas::new(usize::from(size.0), usize::from(size.1));
        for &(index, rect) in areas {
            if let Some(frame) = self.panes[index].1.frame.borrow().clone() {
                paint_pane(&mut canvas, &frame, rect);
            }
            paint_separators(&mut canvas, rect, size);
        }
        canvas
    }

    fn input(&self, index: usize, event: Event) -> io::Result<()> {
        if let Some((_, surface)) = self.panes.get(index)
            && let Some(event) = to_iocraft(event)?
        {
            let _ = surface.input.send(event);
        }
        Ok(())
    }

    fn cycle(&mut self, backwards: bool, messages: &mpsc::UnboundedSender<Message>) {
        let count = self.panes.len();
        if count == 0 {
            return;
        }
        let focus = self.focused();
        let index = if backwards {
            (focus + count - 1) % count
        } else {
            (focus + 1) % count
        };
        self.focus_index(index, messages);
    }
}

fn focus_key(key: KeyEvent) -> Option<bool> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::F(6)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(key.modifiers.contains(KeyModifiers::SHIFT))
        }
        KeyCode::Tab if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(key.modifiers.contains(KeyModifiers::SHIFT))
        }
        KeyCode::BackTab if key.modifiers.contains(KeyModifiers::CONTROL) => Some(true),
        _ => None,
    }
}

fn mouse_target(mut event: MouseEvent, areas: &[(usize, Rect)]) -> Option<(usize, MouseEvent)> {
    let &(index, rect) = areas.iter().find(|(_, rect)| {
        (rect.x..rect.x + rect.width).contains(&event.column)
            && (rect.y..rect.y + rect.height).contains(&event.row)
    })?;
    event.column -= rect.x;
    event.row -= rect.y;
    Some((index, event))
}

type Frames = SelectAll<WatchStream<Option<Arc<Canvas>>>>;

fn watch_frames(scene: &Scene) -> Frames {
    scene
        .panes
        .iter()
        .map(|(_, pane)| WatchStream::from_changes(pane.frame.clone()))
        .collect()
}

#[derive(Default)]
struct Viewport(Option<Size>);

impl Viewport {
    fn render_size(&self) -> Size {
        self.0.unwrap_or((80, 24))
    }

    fn observe(
        &mut self,
        observed: Option<Size>,
        messages: &mpsc::UnboundedSender<Message>,
    ) -> bool {
        let measured = observed.filter(|&(columns, rows)| columns != 0 && rows != 0);
        if measured == self.0 {
            return false;
        }

        let previous = self.render_size();
        self.0 = measured;
        let extent = measured
            .map(|(columns, rows)| WorkspaceExtent::Measured(TerminalSize { columns, rows }));
        let _ = messages.send(Message::Extent(extent));
        previous != self.render_size()
    }
}

pub(crate) async fn run(
    mut scenes: watch::Receiver<Scene>,
    messages: mpsc::UnboundedSender<Message>,
    quit: QuitPolicy,
) -> io::Result<()> {
    let _terminal = Terminal::enter()?;
    let mut input = EventStream::new();
    let mut size_samples = time::interval(Duration::from_millis(250));
    size_samples.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut viewport = Viewport::default();
    viewport.observe(crossterm::terminal::size().ok(), &messages);
    let mut scene = scenes.borrow_and_update().clone();
    let mut frames = watch_frames(&scene);
    let mut areas = scene.areas(viewport.render_size());
    let mut previous = None;
    let mut repaint = true;
    scene.resize(&areas);

    loop {
        let size = viewport.render_size();
        if repaint {
            let canvas = scene.paint(&areas, size);
            if previous.as_ref() != Some(&canvas) {
                draw(&canvas)?;
                previous = Some(canvas);
            }
        }

        repaint = tokio::select! {
            changed = scenes.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                scene = scenes.borrow_and_update().clone();
                frames = watch_frames(&scene);
                areas = scene.areas(size);
                scene.resize(&areas);
                true
            }
            _ = frames.next(), if !frames.is_empty() => true,
            _ = size_samples.tick() => viewport.observe(crossterm::terminal::size().ok(), &messages),
            event = input.next() => {
                match event.transpose()? {
                    None => {
                        let _ = messages.send(Message::Quit);
                        return Ok(());
                    }
                    Some(Event::Resize(columns, rows)) => viewport.observe(Some((columns, rows)), &messages),
                    Some(event) if host_quit(quit, &event) => {
                        let _ = messages.send(Message::Quit);
                        return Ok(());
                    }
                    Some(Event::Key(key)) => {
                        if let Some(backwards) = focus_key(key) {
                            scene.cycle(backwards, &messages);
                            areas = scene.areas(size);
                            scene.resize(&areas);
                            true
                        } else {
                            scene.input(scene.focused(), Event::Key(key))?;
                            false
                        }
                    }
                    Some(Event::Mouse(mouse)) => {
                        if let Some((index, mouse)) = mouse_target(mouse, &areas) {
                            if matches!(mouse.kind, MouseEventKind::Down(_)) {
                                scene.focus_index(index, &messages);
                            }
                            scene.input(index, Event::Mouse(mouse))?;
                        }
                        false
                    }
                    Some(event) => {
                        scene.input(scene.focused(), event)?;
                        false
                    }
                }
            }
        };
        if size != viewport.render_size() {
            areas = scene.areas(viewport.render_size());
            scene.resize(&areas);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{Direction, Placement};
    use crossterm::event::MouseButton;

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

    #[test]
    fn workspace_extent_tracks_availability_separately_from_render_size() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut viewport = Viewport::default();

        assert_eq!(viewport.render_size(), (80, 24));
        assert!(!viewport.observe(Some((0, 20)), &tx));
        assert!(rx.try_recv().is_err());

        assert!(!viewport.observe(Some((80, 24)), &tx));
        assert!(matches!(
            rx.try_recv().unwrap(),
            Message::Extent(Some(WorkspaceExtent::Measured(TerminalSize {
                columns: 80,
                rows: 24
            })))
        ));
        assert!(!viewport.observe(Some((80, 24)), &tx));
        assert!(rx.try_recv().is_err());

        assert!(viewport.observe(Some((14, 10)), &tx));
        assert!(matches!(
            rx.try_recv().unwrap(),
            Message::Extent(Some(WorkspaceExtent::Measured(TerminalSize {
                columns: 14,
                rows: 10
            })))
        ));
        assert!(viewport.observe(None, &tx));
        assert!(matches!(rx.try_recv().unwrap(), Message::Extent(None)));
        assert_eq!(viewport.render_size(), (80, 24));
    }

    #[test]
    fn custom_layout_uses_placed_pane_ids_for_geometry_and_mouse_input() {
        let ids = ["editor".to_owned(), "preview".to_owned()];
        let mut tree = SplitTree::preset(Layout::Horizontal, &ids);
        assert!(tree.place("preview", &Placement::new("editor", Direction::Above, 60)));
        let scene = Scene {
            tree: Some(tree),
            panes: ids.into_iter().map(|id| (id, Surface::new().0)).collect(),
            focus: Some("preview".to_owned()),
            ..Scene::default()
        };

        let areas = scene.areas((80, 21));
        scene.resize(&areas);
        assert_eq!(*scene.panes[0].1.size.borrow(), (80, 8));
        assert_eq!(*scene.panes[1].1.size.borrow(), (80, 12));

        let mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: 14,
            modifiers: KeyModifiers::NONE,
        };
        let (index, local) = mouse_target(mouse, &areas).unwrap();
        assert_eq!((index, local.column, local.row), (0, 4, 1));

        assert_eq!(scene.areas((18, 8)), vec![(1, Rect::full((18, 8)))]);
        assert!(scene.areas((0, 24)).is_empty());
    }

    #[test]
    fn composition_preserves_style_and_clips_wide_glyph_at_gutter() {
        let mut pane = Canvas::new(5, 1);
        let mut pane_view = pane.subview_mut(0, 0, 0, 0, 5, 1);
        let mut style = CanvasTextStyle::default();
        style.underline = true;
        pane_view.set_text(0, 0, "abc界", style);
        pane_view.set_background_color(0, 0, 2, 1, Color::Blue);
        pane_view.set_hyperlink(1, 0, 1, 1, Some("https://example.com".into()));

        let mut scene = Canvas::new(8, 1);
        let rect = Rect {
            x: 1,
            y: 0,
            width: 4,
            height: 1,
        };
        paint_pane(&mut scene, &pane, rect);
        paint_separators(&mut scene, rect, (8, 1));

        assert_eq!(
            scene.cell(1, 0).unwrap().background_color,
            Some(Color::Blue)
        );
        assert_eq!(
            scene.cell(2, 0).unwrap().hyperlink.as_deref(),
            Some("https://example.com")
        );
        assert_eq!(scene.cell(3, 0).unwrap().text_style(), Some(&style));
        assert!(scene.cell(4, 0).unwrap().is_empty());
        assert_eq!(scene.cell(5, 0).unwrap().text(), Some("│"));
        assert!(scene.cell(6, 0).unwrap().is_empty());
    }

    #[test]
    fn mouse_routing_uses_local_coordinates_and_ignores_gutters() {
        let areas = placements(Layout::Sidebar, (100, 20), 3, 0);
        let mut mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 69,
            row: 13,
            modifiers: KeyModifiers::SHIFT,
        };
        let (index, local) = mouse_target(mouse, &areas).unwrap();
        assert_eq!(index, 2);
        assert_eq!((local.column, local.row), (2, 2));
        assert_eq!(local.modifiers, KeyModifiers::SHIFT);

        mouse.column = areas[1].1.x - 1;
        assert!(mouse_target(mouse, &areas).is_none());
    }

    #[test]
    fn focus_wraps_without_stealing_plain_tab() {
        let mut scene = Scene {
            panes: ["editor", "preview"]
                .into_iter()
                .map(|name| (name.to_owned(), Surface::new().0))
                .collect(),
            focus: Some("editor".to_owned()),
            ..Scene::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        scene.cycle(true, &tx);
        assert_eq!(scene.focused(), 1);
        assert!(matches!(rx.try_recv().unwrap(), Message::Focus(id) if id == "preview"));
        scene.cycle(false, &tx);
        assert_eq!(scene.focused(), 0);
        assert_eq!(
            focus_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            focus_key(KeyEvent::new(KeyCode::F(6), KeyModifiers::SHIFT)),
            Some(true)
        );
    }

    #[tokio::test]
    async fn scene_composes_latest_frame_at_the_resized_pane_origin() -> io::Result<()> {
        use iocraft::backend::TerminalBackend;

        let editor = Surface::new().0;
        let (preview, mut backend) = Surface::new();
        let scene = Scene {
            panes: vec![("editor".into(), editor), ("preview".into(), preview)],
            ..Scene::default()
        };
        let size = (57, 9);
        let areas = scene.areas(size);
        scene.resize(&areas);
        assert_eq!(backend.size(), Some((28, 9)));

        let mut frames = watch_frames(&scene);
        let mut frame = Canvas::new(28, 1);
        frame.subview_mut(0, 0, 0, 0, 28, 1).set_text(
            0,
            0,
            "Rendered preview",
            CanvasTextStyle::default(),
        );
        backend.write_canvas(None, &frame)?;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), frames.next())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            scene.paint(&areas, size).get_text(29, 0, 28, 1),
            "Rendered preview"
        );
        Ok(())
    }
}
