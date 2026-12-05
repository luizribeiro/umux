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
