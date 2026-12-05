use std::io;

use iocraft::prelude::*;
use umux::{Host, Layout, Pane, Shared, Workspace, use_shared, use_workspace};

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

#[component]
fn Editor(mut hooks: Hooks, props: &DraftProps) -> impl Into<AnyElement<'static>> {
    use_shortcuts(&mut hooks, "preview");
    let size = hooks.use_terminal_size();
    let value = use_shared(&mut hooks, &props.draft);
    let draft = props.draft.clone();
    element! {
        View(flex_direction: FlexDirection::Column, padding: 1) {
            Text(content: format!("Editor · {}×{}", size.0, size.1), weight: Weight::Bold)
            Text(content: SHORTCUTS, color: Color::Cyan)
            TextInput(value: value, has_focus: true, on_change: move |text| draft.set(text))
        }
    }
}

#[component]
fn Preview(mut hooks: Hooks, props: &DraftProps) -> impl Into<AnyElement<'static>> {
    use_shortcuts(&mut hooks, "editor");
    let size = hooks.use_terminal_size();
    let value = use_shared(&mut hooks, &props.draft);
    let inventory = use_workspace(&hooks).snapshot();
    let snapshot = use_shared(&mut hooks, &inventory);
    let other = snapshot
        .native_panes
        .iter()
        .filter(|native| {
            !snapshot
                .panes
                .iter()
                .any(|pane| pane.native_id.as_deref() == Some(&native.id))
        })
        .count();
    element! {
        View(flex_direction: FlexDirection::Column, padding: 1) {
            Text(content: format!("Preview · {}×{}", size.0, size.1), weight: Weight::Bold)
            Text(content: SHORTCUTS, color: Color::Cyan)
            Text(content: value)
            Text(content: format!("Other Rex panes: {other}"), color: Color::Cyan)
        }
    }
}

#[component]
fn App(props: &DraftProps) -> impl Into<AnyElement<'static>> {
    element! {
        Workspace(layout: Layout::Sidebar) {
            Pane(id: "editor", title: "umux editor") {
                Editor(draft: props.draft.clone())
            }
            Pane(id: "preview", title: "umux preview") {
                Preview(draft: props.draft.clone())
            }
        }
    }
}

fn main() -> io::Result<()> {
    let host = match std::env::args().nth(1).as_deref() {
        Some("--embedded") => Host::Embedded,
        Some("--rex") => Host::Rex,
        _ => Host::Auto,
    };
    umux::run_with_host(host, || {
        element!(App(draft: Shared::new("Hello, umux".to_owned()))).into_any()
    })
}
