#!/usr/bin/env python3
# Copyright 2026 Stenora contributors
# This program is free software; you can redistribute it and/or
# modify it under the terms of the GNU General Public
# License as published by the Free Software Foundation; either
# version 3 of the License, or (at your option) any later version.
#
# Start Stenora in a terminal.
#
# The terminal interface needs an interactive tty, so it cannot run in
# Writer's process directly. Find a terminal emulator and launch
# `stenora tui` inside it, detached from Writer. The entry points are
# `stenora_Start3`, `stenora_Start3b`, `stenora_Start2` and
# `stenora_Start2b` in `stenoraStart.py`; assign a hotkey or menu entry
# to the one you want.
#
# The browser starts from the directory containing the Writer document
# StenoraStart was launched from (not $HOME / LibreOffice's working directory):
# the document's folder is passed as the terminal's cwd, as
# $STENORA_START_DIR and as `stenora tui --start-dir` so it survives
# terminal emulators that reset their cwd to $HOME.

import os
import shlex
import shutil
import subprocess
import urllib.parse


def _stenora_bin():
    for candidate in (os.environ.get("STENORA_BIN"), shutil.which("stenora")):
        if candidate:
            return candidate
    return "stenora"


# Terminal emulators in preference order, each with the argument form
# that runs a command inside it.
TERMINALS = [
    ("kitty", ["-e"]),
    ("alacritty", ["-e"]),
    ("gnome-terminal", ["--"]),
    ("konsole", ["-e"]),
    ("xfce4-terminal", ["-e"]),
    ("xterm", ["-e"]),
]


def _document_directory():
    """Directory containing the Writer document this macro was run from.

    Returns None for an unsaved/untitled document or when no document is
    available, in which case Stenora falls back to its working directory
    and then $HOME.
    """
    try:
        doc = XSCRIPTCONTEXT.getDocument()
    except Exception:
        return None
    url = ""
    for accessor in ("getURL", "getLocation"):
        try:
            url = getattr(doc, accessor)() or ""
        except Exception:
            url = ""
        if url:
            break
    if not url or not url.startswith("file://"):
        return None
    path = urllib.parse.unquote(urllib.parse.urlparse(url).path or "")
    if not path:
        return None
    directory = path if os.path.isdir(path) else os.path.dirname(path)
    return directory if directory and os.path.isdir(directory) else None


def _launch_tui():
    stenora = _stenora_bin()
    start_dir = _document_directory()
    env = dict(os.environ)
    if start_dir:
        env["STENORA_START_DIR"] = start_dir
    argv = [stenora, "tui"]
    if start_dir:
        argv += ["--start-dir", start_dir]
    for name, flags in TERMINALS:
        terminal = shutil.which(name)
        if not terminal:
            continue
        if name == "xfce4-terminal":
            # xfce4-terminal -e takes one command string.
            command = [" ".join(shlex.quote(part) for part in argv)]
        else:
            command = argv
        subprocess.Popen(
            [terminal] + flags + command,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
            cwd=start_dir,
            env=env,
        )
        return True
    return False


def stenora_Start3(*args):
    _launch_tui()
    return None


def stenora_Start3b(*args):
    _launch_tui()
    return None


def stenora_Start2(*args):
    _launch_tui()
    return None


def stenora_Start2b(*args):
    _launch_tui()
    return None
