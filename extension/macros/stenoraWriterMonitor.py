# Copyright 2026 Stenora contributors
# This program is free software; you can redistribute it and/or
# modify it under the terms of the GNU General Public
# License as published by the Free Software Foundation; either
# version 3 of the License, or (at your option) any later version.
#
# Monitored logging and text shortcuts inside Writer (ADR-0005).
#
# This macro is an addition to the shipped extension. The 55 shipped macros and
# their accelerator/add-on definitions are untouched: the key handler here
# replaces the X11 RECORD/XTEST path with the same XKeyHandler pattern the
# shipped fsTracker macro already uses.
#
# Start/stop with a hotkey assigned to
#   vnd.sun.star.script:stenora.oxt|macros|stenoraWriterMonitor.py$stenora_WriterMonitor?language=Python&location=user:uno_packages
# or Tools > Macros > Run Macro.

import os
import socket
import unohelper
from subprocess import Popen

from com.sun.star.awt import XKeyHandler, Key
from com.sun.star.awt.MessageBoxButtons import BUTTONS_OK
from com.sun.star.awt.MessageBoxType import INFOBOX
from com.sun.star.text.ControlCharacter import PARAGRAPH_BREAK

# The same timestamp targets the shipped tracker macro uses. A tracked key
# fires one of these exactly as before, only the key capture moved here.
MACRO_TIMESTAMP = {
    "A": "fsAnnotationTimeStamp.py$fs_AnnotationTimeStamp",
    "B": "fsBookmark.py$fs_Bookmark",
    "OSD": "fsTimeCode.py$fs_TimeCode",
    "S": "fsTimeStamp.py$fs_TimeStamp",
    "TABLE": "fsTableAutoTimeStamp.py$fs_TableAutoTimeStamp",
    "U": "fsUnclear.py$fs_Unclear_upper",
}

# Reference word_end: a sentence is finished at punctuation or Enter/Tab.
WORD_END = {".", "!", "?", "Enter", "Return", "Tab", "period", "exclam", "question"}

# Module-level state survives repeated macro invocations in one LibreOffice
# process, so the same macro toggles the handler on and off.
_STATE = None


def stenora_WriterMonitor(*args):
    global _STATE
    if _STATE is not None:
        _stop()
        return None

    doc = XSCRIPTCONTEXT.getDocument()
    try:
        controller = doc.getCurrentController()
    except Exception:
        _message("Open a Writer document first", "Monitored Logging", INFOBOX)
        return None

    config = _read_monitoring()
    if config is None:
        _message(
            "Stenora is not running, or its protocol port is closed",
            "Monitored Logging",
            INFOBOX,
        )
        return None

    shortcuts = _load_shortcuts(config["shortcuts_file"])
    handler = WriterKeyHandler(doc, config, shortcuts)
    controller.addKeyHandler(handler)
    _STATE = handler

    # Synchronise the session flags instead of blindly toggling: the session
    # may have been started with monitoring already on.
    if not config["monitor"]:
        _send("monitor\n")
        config["monitor"] = True
    if not config["tracking"]:
        _send("trackon\n")
        config["tracking"] = True

    message = "Monitored logging is ON"
    if shortcuts:
        message += "\n%d shortcuts loaded" % len(shortcuts)
    message += "\n\nRun the macro again to stop."
    _message(message, "Monitored Logging", INFOBOX)
    return None


def _stop():
    global _STATE
    handler = _STATE
    _STATE = None
    if handler is None:
        return
    try:
        handler.controller.removeKeyHandler(handler)
    except Exception:
        pass
    # Re-read the session state: the shipped fsMonitor/fsTracker buttons may
    # have toggled it while this handler was installed.
    latest = _read_monitoring() or handler.config
    if latest.get("monitor"):
        _send("monitor\n")
    if latest.get("tracking"):
        _send("trackoff\n")
    _message("Monitored logging is OFF", "Monitored Logging", INFOBOX)


class WriterKeyHandler(unohelper.Base, XKeyHandler):
    """Accumulates sentences, expands shortcuts and fires tracked timestamps."""

    def __init__(self, doc, config, shortcuts):
        self.doc = doc
        self.controller = doc.getCurrentController()
        self.config = config
        self.shortcuts = shortcuts
        self.sentence = []
        self.word = ""

    def keyPressed(self, event):
        key = event.KeyChar.value
        code = event.KeyCode
        modifiers = event.Modifiers

        # Shift+Ctrl+Alt+K stops, matching the shipped tracker's toggle.
        if (key == "K" or key == "k") and modifiers == 7:
            _stop()
            return True

        if code == Key.BACKSPACE:
            if self.sentence:
                self.sentence.pop(-1)
                self.word = self.word[:-1]
            return False

        # Enter/Tab end a sentence without contributing a control character
        # to the accumulated text.
        if code in (Key.RETURN, Key.TAB):
            self._finish_sentence()
            return False

        if not key or len(key) != 1 or key == "\x00" or key in "\r\n\t":
            # Modifier-only or navigation key: nothing to log.
            return False

        self._type(key)
        if key in WORD_END:
            self._finish_sentence()
        return False

    def keyReleased(self, event):
        return False

    def _type(self, char):
        self.sentence.append(char)
        if char == " ":
            self.word = ""
        else:
            self.word += char

        self._fire_tracked(char)

        if char in self.shortcuts:
            # The shipped `shortcuts` toggle changes session state without
            # telling us; refresh only when an abbreviation is complete.
            latest = _read_monitoring()
            if latest is not None:
                self.config.update(latest)
            if self.config.get("shortcuts"):
                self._expand(char)

    def _fire_tracked(self, char):
        for index, tracked in enumerate(self.config["track_keys"]):
            if tracked not in ("", "None") and tracked == char:
                macro = self.config["track_macros"][index]
                target = MACRO_TIMESTAMP.get(macro)
                if target:
                    command = (
                        "lowriter --nologo "
                        "'vnd.sun.star.script:stenora.oxt|macros|%s"
                        "?language=Python&location=user:uno_packages'"
                    ) % target
                    Popen(command, shell=True)
                return

    def _expand(self, abbreviation):
        expansion = self.shortcuts[abbreviation]
        cursor = self.controller.getViewCursor()
        try:
            cursor.goLeft(len(abbreviation), True)
            text = self.doc.Text
            for index, line in enumerate(expansion.split("\\n")):
                if index:
                    text.insertControlCharacter(cursor, PARAGRAPH_BREAK, False)
                text.insertString(cursor, line.replace("\\t", "\t"), False)
        except Exception:
            return

        # Keep the accumulated sentence in step with what the document now
        # contains, exactly as the reference did after an expansion.
        del self.sentence[-len(abbreviation):]
        self.sentence.append(expansion.replace("\\n", " ").replace("\\t", " "))
        self.sentence.append(" ")
        self.word = ""

        # Keep `get_Shortcut` current for the shipped fsShortcut macro.
        _send("shortcut\n%s|%s\n" % (abbreviation, expansion))

    def _finish_sentence(self):
        text = "".join(self.sentence).strip()
        self.sentence = []
        self.word = ""
        if len(text) < 3:
            return
        _send("sentence\n%s\n" % text)


def _send(command):
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.settimeout(0.5)
        sock.connect((_tcp_server(), _tcp_port()))
        sock.sendall(command.encode("utf-8"))
        sock.close()
    except Exception:
        pass


def _read_monitoring():
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.settimeout(0.5)
        sock.connect((_tcp_server(), _tcp_port()))
        sock.sendall(b"get_monitoring\n")
        data = b""
        while data.count(b"\n") < 6:
            chunk = sock.recv(512)
            if not chunk:
                break
            data += chunk
        sock.close()
        lines = data.decode("utf-8").splitlines()
        if len(lines) < 6:
            return None
        return {
            "shortcuts_file": lines[0],
            "shortcuts": lines[1] == "True",
            "monitor": lines[2] == "True",
            "tracking": lines[3] == "True",
            "track_keys": lines[4].split("|"),
            "track_macros": lines[5].split("|"),
        }
    except Exception:
        return None


def _load_shortcuts(path):
    shortcuts = {}
    try:
        with open(path, "r") as handle:
            for line in handle:
                line = line.rstrip("\n")
                if not line or line.startswith("#"):
                    continue
                try:
                    abbreviation, expansion = line.split("|", 1)
                except ValueError:
                    continue
                shortcuts[abbreviation] = expansion
    except Exception:
        pass
    return shortcuts


def _tcp_server():
    return os.environ.get("STENORA_SERVER", "localhost")


def _tcp_port():
    return int(os.environ.get("STENORA_PORT", "5005"))


def _message(text, title, kind):
    try:
        ctx = XSCRIPTCONTEXT.getComponentContext()
        toolkit = ctx.ServiceManager.createInstanceWithContext(
            "com.sun.star.awt.Toolkit", ctx
        )
        box = toolkit.createMessageBox(None, kind, BUTTONS_OK, title, text)
        box.execute()
    except Exception:
        pass


g_exportedScripts = (stenora_WriterMonitor,)
