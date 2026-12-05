"""Exercise the built-in host with a real Unix pseudoterminal."""

import argparse
import fcntl
import os
import pathlib
import pty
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
    markers = [marker.encode() for marker in markers]
    while not all(marker in output for marker in markers):
        timeout = max(0, deadline - time.monotonic())
        if not select.select([terminal], [], [], timeout)[0]:
            raise AssertionError(f"missing {markers!r} in {output[-1500:]!r}")
        output += os.read(terminal, 65536)
    return output


def smoke(binary):
    leader, terminal = pty.openpty()
    resize(terminal, 96, 20)
    try:
        with subprocess.Popen(
            [str(binary)],
            stdin=terminal, stdout=terminal, stderr=terminal,
            env={**os.environ, "REX_BLOCK": ""},
        ) as app:
            try:
                await_frame(leader, "Editor ·", "Preview ·", "Hello, umux", "Plan the draft")
                os.write(leader, b" - embedded")
                await_frame(leader, "Hello, umux - embedded", "Preview ·")

                os.write(leader, b"\x10")
                await_frame(leader, "Editor · 96×20")
                os.write(leader, b"\x10")
                await_frame(leader, "Editor ·", "Preview ·")

                resize(terminal, 23, 9)
                frame = await_frame(leader, "Editor · 23×9")
                assert "Preview ·".encode() not in frame[frame.rfind(b"\x1b[2J") + 4 :]

                os.write(leader, b"\x0f")
                await_frame(leader, "Preview · 23×9", "Hello, umux")
                os.write(leader, b"\x0f")
                await_frame(leader, "Editor · 23×9", "Hello, umux")
                os.write(leader, b"\x1b[17~")
                await_frame(leader, "Preview · 23×9")

                os.write(leader, b"\x0f")
                await_frame(leader, "Editor · 23×9")
                resize(terminal, 96, 20)
                await_frame(leader, "Editor ·", "Preview ·")
                os.write(leader, b"\r\r\x1b[200~**Strong** and `code`\n\n- Preview item\x1b[201~")
                await_frame(leader, "• Preview item")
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
