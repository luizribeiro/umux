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
In the built-in host, **F6** and **Shift+F6** move focus between panes. The demo
also accepts `--rex` or `--embedded` after Cargo's `--` separator.

The demo opens with a sample Markdown draft. Preview renders headings,
paragraphs, bold, italic, lists, and inline and fenced code while you type.
Scroll a longer preview with the arrow keys, Page Up, Page Down, or the mouse
wheel.

## Components

```rust
use iocraft::prelude::*;
use umux::{Layout, Pane, Workspace};

fn main() -> std::io::Result<()> {
    umux::run(|| {
        element! {
            Workspace(layout: Layout::Sidebar) {
                Pane(id: "main") { Text(content: "Main") }
                Pane(id: "details") { Text(content: "Details") }
            }
        }.into_any()
    })
}
```

`Workspace` supports side-by-side, top-and-bottom, and main-plus-sidebar
presets. Rex interprets the preset when creating a split, then manages its live
geometry. The built-in host reflows panes on resize and shows the focused pane
on small terminals. `placement` on a Pane is an optional Rex anchor
and size request.

Use `Shared<T>` and `use_shared` for state that multiple pane roots read. A
component can get a workspace handle with `use_workspace`, then open, close,
or focus declared panes. `open_pane` accepts a new iocraft element for
programmatic views. For dynamic declarations, give each pane a stable ID and
use it as the iocraft key.

The workspace snapshot lists managed panes and all blocks in the launching Rex
session. Closing a managed pane from Rex updates the snapshot and leaves the
declaration suppressed until it is reopened or removed and added. Shell panes
created directly in Rex stay independent. The detached controller survives
closure of the launching block while other app panes are alive.

The app entry point should delegate to `umux::run` when its first argument is
`--umux-controller` or `--umux-client`. umux uses those arguments to launch
internal processes from the same executable. An app using a CLI parser should
allow those internal invocations through to the runtime first.

## Tests

```sh
cargo test --locked
nix flake check
cargo build --locked --example editor
python3 tests/embedded_smoke.py
python3 tests/rex_smoke.py
```

The Rex smoke test uses a running local Rex server and creates and removes its
own session. It exercises real Rex input, resize, closure, foreign pane
discovery, and controller survival. The tested Rex version is
`0.1.0-preview.22`.
