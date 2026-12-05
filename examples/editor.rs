#[path = "editor/markdown.rs"]
mod markdown;

use std::io;

use iocraft::prelude::*;
use umux::{
    Direction, Host, Pane, Placement, PlacementError, QuitPolicy, Shared, Workspace, bootstrap,
    use_shared, use_workspace,
};

const STARTER_DRAFT: &str = include_str!("editor/starter.md");
const SHORTCUTS: &str = "Ctrl+O Switch pane   Ctrl+P Toggle Preview   Ctrl+Q Quit";

#[derive(Props)]
struct DraftProps {
    #[iocraft(required)]
    draft: Shared<String>,
    #[iocraft(required)]
    quit: Quit,
}

#[derive(Clone)]
struct Quit {
    confirm: bool,
    requested: Shared<bool>,
}

fn use_shortcuts(hooks: &mut Hooks, focus_target: &'static str, quit: &Quit) -> bool {
    let workspace = use_workspace(hooks);
    let panes = workspace.snapshot();
    let requested = use_shared(hooks, &quit.requested);
    let quit = quit.clone();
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
            KeyCode::Char('o') if focus_target == "editor" => {
                let _ = workspace
                    .open("editor")
                    .and_then(|()| workspace.focus("editor"));
            }
            KeyCode::Char('o') if is_open(focus_target) => {
                let _ = workspace.focus(focus_target);
            }
            KeyCode::Char('q') if quit.confirm && !quit.requested.get() => {
                quit.requested.set(true);
            }
            KeyCode::Char('q') => {
                let _ = workspace.quit();
            }
            _ => {}
        }
    });
    requested
}

#[derive(Default, Props)]
struct PaneBodyProps {
    label: String,
    quit_requested: bool,
    children: Vec<AnyElement<'static>>,
}

#[component]
fn PaneBody(mut hooks: Hooks, props: &mut PaneBodyProps) -> impl Into<AnyElement<'static>> {
    let (width, height) = hooks.use_terminal_size();
    let extent = use_workspace(&hooks).extent();
    let label = format!("{} · {width}×{height}", props.label);
    let label = match use_shared(&mut hooks, &extent) {
        Some(extent) => {
            let size = extent.size();
            format!("{label} · Workspace {}×{}", size.columns, size.rows)
        }
        None => label,
    };
    let shortcuts = if props.quit_requested {
        "Press Ctrl+Q again to quit"
    } else {
        SHORTCUTS
    };
    element! {
        View(width: width, height: height, flex_direction: FlexDirection::Column, padding: 1) {
            View(flex_direction: FlexDirection::Column, flex_shrink: 0.0_f32) {
                Text(content: label, weight: Weight::Bold)
                Text(content: shortcuts, color: Color::Cyan)
            }
            View(flex_grow: 1.0_f32, flex_basis: FlexBasis::Length(0), min_height: 0, overflow: Overflow::Hidden) {
                #(std::mem::take(&mut props.children))
            }
        }
    }
}

#[component]
fn Editor(mut hooks: Hooks, props: &DraftProps) -> impl Into<AnyElement<'static>> {
    let quit_requested = use_shortcuts(&mut hooks, "preview", &props.quit);
    let value = use_shared(&mut hooks, &props.draft);
    let draft = props.draft.clone();
    let mut input = hooks.use_ref_default::<TextInputHandle>();
    let first_line_end = value.lines().next().map_or(0, str::len);
    hooks.use_effect(move || input.write().set_cursor_offset(first_line_end), ());
    element! {
        PaneBody(label: "Editor", quit_requested: quit_requested) {
            TextInput(handle: input, multiline: true, value: value, has_focus: true, on_change: move |text| draft.set(text))
        }
    }
}

#[component]
fn Preview(mut hooks: Hooks, props: &DraftProps) -> impl Into<AnyElement<'static>> {
    let quit_requested = use_shortcuts(&mut hooks, "editor", &props.quit);
    let value = use_shared(&mut hooks, &props.draft);
    let rendered = hooks.use_memo(|| markdown::spans(&value), &value);
    element! {
        PaneBody(label: "Preview", quit_requested: quit_requested) {
            ScrollView {
                MixedText(contents: rendered)
            }
        }
    }
}

#[derive(Default, Props)]
struct AppProps {
    confirm_quit: bool,
}

#[component]
fn App(mut hooks: Hooks, props: &AppProps) -> impl Into<AnyElement<'static>> {
    let draft = hooks.use_const(|| Shared::new(STARTER_DRAFT.to_owned()));
    let quit = Quit {
        confirm: props.confirm_quit,
        requested: hooks.use_const(|| Shared::new(false)),
    };
    let workspace = use_workspace(&hooks);
    let extent = use_shared(&mut hooks, &workspace.extent());
    let mut previous = hooks.use_ref(|| false);
    let wide = match extent.map(|extent| extent.size().columns) {
        Some(120..) => true,
        Some(..=100) => false,
        _ => previous.get(),
    };
    previous.set(wide);
    let direction = if wide {
        Direction::Right
    } else {
        Direction::Below
    };
    let placement = Placement::new("editor", direction, 50);
    let mut requested = hooks.use_ref(|| None);
    let reflow = hooks.use_async_handler(move |(wide, placement)| {
        let workspace = workspace.clone();
        let mut requested = requested;
        async move {
            if let Err(error) = workspace.place("preview", placement).await {
                if requested.get() == Some(wide) {
                    requested.set(None);
                }
                if !matches!(error, PlacementError::PaneUnavailable(_)) {
                    eprintln!("umux editor: {error}");
                }
            }
        }
    });
    let effect_placement = placement.clone();
    let measured_size = extent.map(|extent| {
        let size = extent.size();
        (size.columns, size.rows)
    });
    hooks.use_effect(
        move || {
            if measured_size.is_some() && requested.get() != Some(wide) {
                requested.set(Some(wide));
                reflow((wide, effect_placement));
            }
        },
        (wide, measured_size),
    );
    element! {
        Workspace {
            Pane(id: "editor", title: "umux editor") {
                Editor(draft: draft.clone(), quit: quit.clone())
            }
            Pane(id: "preview", title: "umux preview", placement: Some(placement)) {
                Preview(draft: draft, quit: quit)
            }
        }
    }
}

fn main() -> io::Result<()> {
    let Some(launch) = bootstrap()? else {
        return Ok(());
    };
    let mut confirm = false;
    for argument in launch.args_os().skip(1) {
        if argument == "--help" {
            println!("Usage: editor [--confirm-quit]");
            return Ok(());
        }
        if argument == "--confirm-quit" {
            confirm = true;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unknown argument: {argument:?}"),
            ));
        }
    }
    launch.run(Host::Auto, QuitPolicy::Application, move || {
        Ok(element!(App(confirm_quit: confirm)).into_any())
    })
}
