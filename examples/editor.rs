#[path = "editor/markdown.rs"]
mod markdown;

use std::io;

use iocraft::prelude::*;
use umux::{Host, Layout, Pane, Shared, Workspace, WorkspaceExt, use_shared, use_workspace};

const STARTER_DRAFT: &str = include_str!("editor/starter.md");
const SHORTCUTS: &str = "Ctrl+O Switch pane   Ctrl+P Toggle Preview   Ctrl+Q Quit";

#[derive(Props)]
struct DraftProps {
    #[iocraft(required)]
    draft: Shared<String>,
}

fn use_shortcuts(hooks: &mut Hooks, focus_target: &'static str) {
    let workspace = use_workspace(hooks);
    let panes = workspace.snapshot();
    hooks.use_terminal_events(move |event| {
        let TerminalEvent::Key(key) = event else {
            return;
        };
        if key.kind != KeyEventKind::Press || key.modifiers != KeyModifiers::CONTROL {
            return;
        }
        let snapshot = panes.get();
        let is_open = |id| snapshot.panes.iter().any(|pane| pane.id == id);
        match key.code {
            KeyCode::Char('p') if is_open("preview") => {
                let _ = workspace.close("preview");
            }
            KeyCode::Char('p') => {
                let _ = workspace.open("preview");
            }
            KeyCode::Char('o') if is_open(focus_target) => {
                let _ = workspace.focus(focus_target);
            }
            KeyCode::Char('o') if focus_target == "editor" => {
                let _ = workspace
                    .open("editor")
                    .and_then(|()| workspace.focus("editor"));
            }
            _ => {}
        }
    });
}

#[derive(Default, Props)]
struct PaneBodyProps {
    label: String,
    children: Vec<AnyElement<'static>>,
}

#[component]
fn PaneBody(mut hooks: Hooks, props: &mut PaneBodyProps) -> impl Into<AnyElement<'static>> {
    let (width, height) = hooks.use_terminal_size();
    element! {
        View(width: width, height: height, flex_direction: FlexDirection::Column, padding: 1) {
            View(flex_direction: FlexDirection::Column, flex_shrink: 0.0_f32) {
                Text(content: format!("{} · {width}×{height}", props.label), weight: Weight::Bold)
                Text(content: SHORTCUTS, color: Color::Cyan)
            }
            View(flex_grow: 1.0_f32, flex_basis: FlexBasis::Length(0), min_height: 0, overflow: Overflow::Hidden) {
                #(std::mem::take(&mut props.children))
            }
        }
    }
}

#[component]
fn Editor(mut hooks: Hooks, props: &DraftProps) -> impl Into<AnyElement<'static>> {
    use_shortcuts(&mut hooks, "preview");
    let value = use_shared(&mut hooks, &props.draft);
    let draft = props.draft.clone();
    let mut input = hooks.use_ref_default::<TextInputHandle>();
    let first_line_end = value.lines().next().map_or(0, str::len);
    hooks.use_effect(move || input.write().set_cursor_offset(first_line_end), ());
    element! {
        PaneBody(label: "Editor") {
            TextInput(handle: input, multiline: true, value: value, has_focus: true, on_change: move |text| draft.set(text))
        }
    }
}

#[component]
fn Preview(mut hooks: Hooks, props: &DraftProps) -> impl Into<AnyElement<'static>> {
    use_shortcuts(&mut hooks, "editor");
    let value = use_shared(&mut hooks, &props.draft);
    let rendered = hooks.use_memo(|| markdown::spans(&value), &value);
    element! {
        PaneBody(label: "Preview") {
            ScrollView {
                MixedText(contents: rendered)
            }
        }
    }
}

#[component]
fn App(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let draft = hooks.use_const(|| Shared::new(STARTER_DRAFT.to_owned()));
    element! {
        Workspace(layout: Layout::Sidebar) {
            Pane(id: "editor", title: "umux editor") {
                Editor(draft: draft.clone())
            }
            Pane(id: "preview", title: "umux preview") {
                Preview(draft: draft)
            }
        }
    }
}

fn main() -> io::Result<()> {
    let app = element!(App);
    match std::env::args().nth(1).as_deref() {
        Some("--embedded") => app.run_workspace_on(Host::Embedded),
        Some("--rex") => app.run_workspace_on(Host::Rex),
        _ => app.run_workspace(),
    }
}
