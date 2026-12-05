# umux

umux runs iocraft workspaces with native panes in Rex or inside one terminal. One
process owns the component state and renders the views. Each Rex pane runs a
small client for keyboard input, mouse input, terminal sizing, and display.

## Try it

From a Rex terminal or an ordinary terminal on Unix:

```sh
nix develop
cargo run --locked --example editor
```

The demo uses Rex inside a Rex pane and the embedded host in a plain terminal.

Use **Ctrl+O** to switch focus between panes, **Ctrl+P** to toggle Preview,
and **Ctrl+Q** to quit. If Rex closes Editor, **Ctrl+O** from Preview reopens it.
In the built-in host, **F6** and **Shift+F6** move focus between panes.

The demo opens with a sample Markdown draft. Preview renders headings,
paragraphs, bold, italic, lists, and inline and fenced code while you type.
It moves beside Editor at 120 workspace columns and below it at 100 columns.
Scroll a longer preview with the arrow keys, Page Up, Page Down, or the mouse
wheel. Pass `--confirm-quit` to require a second Ctrl+Q.

## Components

```rust
use iocraft::prelude::*;
use umux::{Layout, Pane, Workspace, WorkspaceExt};

fn main() -> std::io::Result<()> {
    element! {
        Workspace(layout: Layout::Sidebar) {
            Pane(id: "main") { Text(content: "Main") }
            Pane(id: "details") { Text(content: "Details") }
        }
    }
    .run_workspace()
}
```

`Workspace` supports side-by-side, top-and-bottom, and main-plus-sidebar
presets. Rex interprets the preset when creating a split, then manages its live
geometry. The built-in host reflows panes on resize and shows the focused pane
on small terminals. `placement` on a Pane chooses an anchor, direction, and
split percentage when that pane opens.

Use `Shared<T>` and `use_shared` for state that multiple pane roots read. A
component can get a workspace handle with `use_workspace`, then open, close,
or focus declared panes. `open_pane` accepts a new iocraft element for
programmatic views. For dynamic declarations, give each pane a stable ID and
use it as the iocraft key.

Use `workspace.run_floating_terminal(title, [left, top, width, height], &command)`
to run an external program, such as an editor, over the workspace. The bounds
are fractions of the tab. The terminal gets focus and closes when the command
exits. Check `workspace.supports_floating_terminal()` before calling it. Apps
running in the built-in host can hand off the regular terminal to the editor.

Read `use_shared(&mut hooks, &workspace.extent())` from the root component to
observe the workspace's available terminal cells. iocraft's
`hooks.use_terminal_size()` reports the viewport of the pane rendering that
component. Embedded extent is the outer terminal size, including when there
is room for only one pane. Rex reads a single pane's terminal grid or estimates
the size of a tiled region by combining its grids. Interleaved foreign panes,
incompatible client scales or sizes, and layouts across tabs can make the
extent unavailable. Rex's estimate can differ by the width of a gutter.

For responsive layouts, choose breakpoints in the app and request a live
move when the layout mode changes. The percentage is the moved pane's share
of the new split.

```rust
workspace
    .place("details", Placement::new("main", Direction::Below, 55))
    .await?;
```

`place` keeps the pane's render root and on Rex keeps its native block ID.
An already-satisfied request leaves the split alone. A regular redraw
preserves divider adjustments.

The workspace snapshot lists managed panes and all blocks in the launching Rex
session. Closing a managed pane from Rex updates the snapshot and leaves the
declaration suppressed until it is reopened or removed and added. Shell panes
created directly in Rex stay independent. The detached controller survives
closure of the launching block while other app panes are alive.

### Applications with their own command line

Call `umux::bootstrap()` from synchronous `main` before parsing arguments.
A thin Rex pane client completes inside bootstrap and returns `None`. For
`Some(launch)`, parse `launch.args_os()`, which includes the original program
name. Handle commands such as `--help` before starting a workspace. Pass the
app factory to `launch.run(Host::Auto, QuitPolicy::Application, factory)` to
initialize the app in its owning process. In this mode, the active pane
receives Ctrl+Q and the app can call `workspace.quit()` when ready.
`run_workspace()` retains the automatic Ctrl+Q shortcut.

## Tests

```sh
cargo test --locked --all-targets
nix flake check
cargo build --locked --example editor
python3 tests/embedded_smoke.py
python3 tests/rex_smoke.py
```

The smoke tests exercise responsive reflow, independent pane sizing, and
application-owned quit. The Rex smoke test creates and removes its own
session on a running local server. On `0.1.0-preview.22`, it drives reflow
using terminal `size` grids and checks the split direction through
`session.view`.
