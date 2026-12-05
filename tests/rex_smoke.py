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
    view = result("api", "call", "-s", session, "session.view")
    return {
        block["block_id"]: block["label"]
        for window in view["windows"]
        for layer in window["layers"]
        for block in layer["blocks"]
    }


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

    resize(editor, 61, 17)
    resize(preview, 49, 19)
    capture(editor, "Editor · 61×17")
    capture(preview, "Preview · 49×19")
    paragraph = (
        "This is a live Markdown notebook. The preview renders the same draft as "
        "you type, so you can see what a revision looks like right away."
    )
    assert paragraph not in capture(preview, "Plan the draft")
    resize(preview, 140, 22)
    capture(preview, "Preview · 140×22")
    capture(preview, paragraph)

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
            for window in result("api", "call", "-s", session, "session.view")["windows"]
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
    await_value("shutdown preserves the foreign shell", lambda: blocks(session) == {shell: "foreign-shell"})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="target/debug/examples/editor", type=pathlib.Path)
    args = parser.parse_args()
    label = f"umux-smoke-{uuid.uuid4().hex[:8]}"
    created = result("new", label, "--shell=none", "--keep-open", "--json",
                     "--", str(args.binary.resolve(strict=True)))
    session = created["session_id"]
    try:
        smoke(session, created["initial_windows"][0]["block_ids"][0])
    finally:
        rex("kill", session)
    print("Rex smoke passed")


if __name__ == "__main__":
    main()
