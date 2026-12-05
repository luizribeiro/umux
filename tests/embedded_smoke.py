"""Exercise the built-in host with a real Unix pseudoterminal."""

import argparse
import fcntl
import os
import pathlib
import pty
import re
import select
import struct
import subprocess
import termios
import time


def resize(terminal, columns, rows):
    fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))


def await_frame(terminal, *markers):
    deadline = time.monotonic() + 10
    output = b""
    visible = b""
    markers = [marker.encode() for marker in markers]
    while not all(marker in visible for marker in markers):
        timeout = max(0, deadline - time.monotonic())
        if not select.select([terminal], [], [], timeout)[0]:
            missing = [marker for marker in markers if marker not in visible]
            raise AssertionError(f"missing {missing!r} in frame {visible[-3000:]!r}")
        output += os.read(terminal, 65536)
        visible = re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", output)
    return output


def smoke(binary):
    help_text = subprocess.check_output(
        [str(binary), "--help"], stdin=subprocess.DEVNULL, text=True,
        env={**os.environ, "REX_BLOCK": ""},
    )
    assert "Usage: editor" in help_text
    leader, terminal = pty.openpty()
    resize(terminal, 144, 32)
    try:
        with subprocess.Popen(
            [str(binary), "--confirm-quit"],
            stdin=terminal, stdout=terminal, stderr=terminal,
            env={**os.environ, "REX_BLOCK": ""},
        ) as app:
            try:
                await_frame(leader, "Editor · 72×32", "Preview · 71×32", "Workspace 144×32",
                            "Hello, umux", "Plan the draft")
                os.write(leader, b" - embedded")
                await_frame(leader, "Hello, umux - embedded", "Preview ·")
                os.write(leader, b"\x1b[D\x1b[17~\x1b[F")
                await_frame(leader, "Your next section")

                resize(terminal, 96, 32)
                await_frame(leader, "Editor · 96×16", "Preview · 96×15", "Workspace 96×32")
                resize(terminal, 144, 32)
                await_frame(leader, "Editor · 72×32", "Preview · 71×32", "Workspace 144×32",
                            "Take a revision pass")

                resize(terminal, 40, 8)
                frame = await_frame(leader, "Preview · 40×8", "Workspace 40×8")
                assert "Editor ·".encode() not in frame[frame.rfind(b"\x1b[2J") + 4 :]
                os.write(leader, b"\x0f")
                await_frame(leader, "Editor · 40×8", "Workspace 40×8")
                os.write(leader, b"!")
                await_frame(leader, "Hello, umux - embedde!d")
                os.write(leader, b"\x1b[17~")
                await_frame(leader, "Preview · 40×8")
                os.write(leader, b"\x0f")
                await_frame(leader, "Editor · 40×8")

                resize(terminal, 144, 32)
                await_frame(leader, "Editor · 72×32", "Preview · 71×32")
                os.write(leader, b"\x10")
                await_frame(leader, "Editor · 144×32")
                os.write(leader, b"\x10")
                await_frame(leader, "Editor ·", "Preview ·")
                os.write(leader, b"\x1b[F\r\r\x1b[200~**Strong** and `code`\n\n- Preview item\x1b[201~")
                await_frame(leader, "• Preview item")
                os.write(leader, b"\x11")
                await_frame(leader, "Press Ctrl+Q again to quit")
                assert app.poll() is None
                os.write(leader, b"\x11")
                assert app.wait(timeout=5) == 0
            finally:
                if app.poll() is None:
                    app.kill()
    finally:
        os.close(terminal)
        os.close(leader)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="target/debug/examples/editor", type=pathlib.Path)
    smoke(parser.parse_args().binary.resolve(strict=True))
    print("Embedded smoke passed")
