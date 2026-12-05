"""Exercise the iocraft demo in an isolated session on a running Rex server."""

import argparse
import json
import pathlib
import subprocess
import time
import uuid


def rex(*args):
    return subprocess.check_output(
        ["rex", "--autostart=false", "--color=never", *args], text=True, timeout=15
    )


def result(*args):
    return json.loads(rex(*args))


def await_value(description, read, matches=bool):
    deadline = time.monotonic() + 10
    while True:
        value = read()
        if matches(value):
            return value
        if time.monotonic() >= deadline:
            raise AssertionError(f"{description}: last value was {value!r}")
        time.sleep(0.1)


def blocks(session):
    return {
        block["block_id"]: block["label"]
        for window in windows(session)
        for layer in window["layers"]
        for block in layer["blocks"]
    }


def windows(session):
    return result("api", "call", "-s", session, "session.view")["windows"]


def first_split(session):
    return windows(session)[0]["layers"][0]["layout"].get("split", {})


def wait_direction(session, direction):
    return await_value(
        f"{direction} split", lambda: first_split(session),
        lambda split: split.get("direction") == direction,
    )


def labeled_pane(session, label):
    return await_value(
        f"create {label}",
        lambda: next((bid for bid, title in blocks(session).items() if title == label), None),
    )


def capture(block, expected):
    return await_value(
        f"capture {expected!r}",
        lambda: rex("capture", "-b", block, "--trim"),
        lambda text: expected in text,
    )


def press(block, key):
    rex("send-key", "-b", block, key)


def resize(block, columns, rows):
    rex("block", "call", "-b", block, "resize", json.dumps(dict(columns=columns, rows=rows)))


def smoke(session, editor):
    preview = labeled_pane(session, "umux preview")
    capture(editor, "# Hello, umux")
    capture(preview, "Plan the draft")
    rex("send", "-b", editor, " - shared through Rex")
    capture(preview, "Hello, umux - shared through Rex")

    wait_direction(session, "vertical")
    resize(editor, 144, 18)
    resize(preview, 144, 18)
    wait_direction(session, "horizontal")
    resize(editor, 70, 25)
    resize(preview, 70, 25)
    capture(preview, "Preview · 70×25 · Workspace 140×25")

    press(editor, "left")
    rex("block", "focus", "-s", session, preview)
    press(preview, "end")
    capture(preview, "Your next section")
    resize(editor, 46, 25)
    resize(preview, 46, 25)
    wait_direction(session, "vertical")
    resize(editor, 96, 15)
    resize(preview, 96, 15)
    capture(preview, "Preview · 96×15 · Workspace 96×30")
    resize(editor, 144, 15)
    resize(preview, 144, 15)
    split = wait_direction(session, "horizontal")
    assert split["before"]["block_id"] == editor
    assert split["after"]["block_id"] == preview
    assert set(blocks(session)) == {editor, preview}
    assert windows(session)[0]["focused_block_id"] == preview
    moved = capture(preview, "Workspace 288×15")
    assert "Hello, umux" not in moved, moved

    result("api", "call", "-s", session, "session.resize_pane", json.dumps(dict(
        before_block_id=editor, after_block_id=preview, direction="horizontal", ratio=0.4,
    )))
    press(preview, "home")
    rex("send", "-b", editor, "!")
    capture(preview, "shared through Re!x")
    assert abs(first_split(session)["ratio"] - 0.4) < 1e-6
    press(editor, "right")
    press(editor, "backspace")
    press(editor, "backspace")
    rex("send", "-b", editor, "x")
    capture(preview, "shared through Rex")

    rex("block", "focus", "-s", session, editor)

    press(editor, "ctrl+p")
    await_value("programmatic close", lambda: preview not in blocks(session))
    press(editor, "ctrl+p")
    preview = labeled_pane(session, "umux preview")

    rex("block", "close", "-s", session, preview)
    await_value("native close", lambda: preview not in blocks(session))
    rex("send", "-b", editor, "!")
    capture(editor, "shared through Rex!")
    assert "umux preview" not in blocks(session).values()
    press(editor, "ctrl+p")
    preview = labeled_pane(session, "umux preview")
    capture(preview, "shared through Rex!")

    shell = result("split", "-s", session, "-b", editor, "--label=foreign-shell",
                   "--focus=false", "--json")["block_ids"][0]
    assert "Other Rex panes" not in capture(preview, "shared through Rex!")
    assert blocks(session)[shell] == "foreign-shell"

    for source, target in ((editor, preview), (preview, editor)):
        press(source, "ctrl+o")
        await_value(f"switch focus to {target}", lambda: any(
            window.get("focused_block_id") == target
            for window in windows(session)
        ))

    rex("block", "close", "-s", session, editor)
    await_value("close first pane", lambda: editor not in blocks(session))
    press(preview, "ctrl+o")
    editor = labeled_pane(session, "umux editor")
    capture(editor, "shared through Rex!")

    press(editor, "end")
    press(editor, "enter")
    press(editor, "enter")
    rex("send", "-b", editor, "\x1b[200~**Strong** and `code`\n\n- Preview item\x1b[201~")
    capture(editor, "**Strong**")
    rendered = capture(preview, "• Preview item")
    assert "Strong and code" in rendered
    assert "**Strong**" not in rendered

    paragraphs = "\n\n".join(f"Paragraph {n}." for n in range(1, 21))
    rex("send", "-b", editor, f"\x1b[200~\n\n{paragraphs}\n\nEnd of draft.\x1b[201~")
    capture(editor, "End of draft.")
    assert "End of draft." not in capture(preview, "Paragraph 1.")
    press(preview, "end")
    capture(preview, "Your next section")
    press(preview, "home")
    capture(preview, "Paragraph 1.")
    press(preview, "ctrl+q")
    capture(preview, "Press Ctrl+Q again to quit")
    assert set(blocks(session)) == {editor, preview, shell}
    press(preview, "ctrl+q")
    await_value("shutdown preserves the foreign shell", lambda: blocks(session) == {shell: "foreign-shell"})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="target/debug/examples/editor", type=pathlib.Path)
    args = parser.parse_args()
    label = f"umux-smoke-{uuid.uuid4().hex[:8]}"
    created = result("new", label, "--shell=none", "--keep-open", "--json",
                     "--", str(args.binary.resolve(strict=True)), "--confirm-quit")
    session = created["session_id"]
    try:
        smoke(session, created["initial_windows"][0]["block_ids"][0])
    finally:
        rex("kill", session)
    print("Rex smoke passed")


if __name__ == "__main__":
    main()
