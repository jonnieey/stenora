# Copyright 2026 Stenora contributors
# This program is free software; you can redistribute it and/or
# modify it under the terms of the GNU General Public
# License as published by the Free Software Foundation; either
# version 3 of the License, or (at your option) any later version.
#
# Search the monitored sentences for the loaded audio and jump to one.
#
# Addition to the shipped extension; the shipped fsMonitorSearch macro and its
# add-on definition stay untouched. This version asks Stenora for the rows
# instead of opening fsMonitor.db, because the data now lives in the main
# database (ADR-0005).

import os
import socket

import uno
import unohelper
from com.sun.star.awt import XActionListener, XItemListener, XKeyListener, Key
from com.sun.star.awt import FontDescriptor as FD


def stenora_SentenceSearch(*args):
    dialog = SentenceSearch()
    if dialog.media_path:
        dialog.show()


class SentenceSearch(unohelper.Base, XItemListener):
    def __init__(self):
        doc = XSCRIPTCONTEXT.getDocument()
        self.doc = doc
        self.parent = doc.CurrentController.Frame.ContainerWindow
        self.media_path = ""
        self.rows = []
        self.dialog = None

        selection = ""
        try:
            selected = doc.getCurrentSelection().getByIndex(0)
            selection = selected.getString()
        except Exception:
            pass

        self.query = _sql_like(selection)
        self.media_path = _current_media()
        self.status = ""

    def show(self):
        ctx = uno.getComponentContext()
        manager = ctx.ServiceManager
        toolkit = manager.createInstanceWithContext(
            "com.sun.star.awt.ExtToolkit", ctx
        )
        model = manager.createInstanceWithContext(
            "com.sun.star.awt.UnoControlDialogModel", ctx
        )
        dialog = manager.createInstanceWithContext(
            "com.sun.star.awt.UnoControlDialog", ctx
        )

        font = FD()
        font.Name = "Monospace"
        font.Height = 10

        model.setPropertyValue("PositionX", 400)
        model.setPropertyValue("PositionY", 20)
        model.setPropertyValue("Width", 270)
        model.setPropertyValue("Height", 210)
        model.setPropertyValue("Title", "Search %s" % os.path.basename(self.media_path))
        model.setPropertyValue("Closeable", True)
        model.setPropertyValue("Sizeable", True)

        edit = model.createInstance("com.sun.star.awt.UnoControlEditModel")
        edit.PositionX = 5
        edit.PositionY = 8
        edit.Width = 260
        edit.Height = 15
        edit.Name = "Query"
        edit.Text = self.query
        edit.setPropertyValue("FontDescriptor", font)
        model.insertByName("Query", edit)

        search = model.createInstance("com.sun.star.awt.UnoControlButtonModel")
        search.PositionX = 5
        search.PositionY = 27
        search.Width = 35
        search.Height = 15
        search.Name = "Search"
        search.Label = "Search"
        model.insertByName("Search", search)

        label = model.createInstance("com.sun.star.awt.UnoControlFixedTextModel")
        label.PositionX = 45
        label.PositionY = 30
        label.Width = 220
        label.Height = 10
        label.Name = "Status"
        label.Label = ""
        label.setPropertyValue("FontDescriptor", font)
        model.insertByName("Status", label)

        listing = model.createInstance("com.sun.star.awt.UnoControlListBoxModel")
        listing.PositionX = 5
        listing.PositionY = 47
        listing.Width = 260
        listing.Height = 125
        listing.Dropdown = False
        listing.Name = "Results"
        listing.Border = 2
        listing.setPropertyValue("FontDescriptor", font)
        model.insertByName("Results", listing)

        quit_button = model.createInstance("com.sun.star.awt.UnoControlButtonModel")
        quit_button.PositionX = 5
        quit_button.PositionY = 180
        quit_button.Width = 30
        quit_button.Height = 14
        quit_button.Name = "Quit"
        quit_button.Label = "Quit"
        model.insertByName("Quit", quit_button)

        dialog.setModel(model)
        self.dialog = dialog

        dialog.getControl("Results").addItemListener(self)
        dialog.getControl("Search").addActionListener(ActionListener(self))
        dialog.getControl("Search").setActionCommand("Search")
        dialog.getControl("Quit").addActionListener(ActionListener(self))
        dialog.getControl("Quit").setActionCommand("Quit")
        dialog.getControl("Query").addKeyListener(KeyListener(self))
        dialog.getControl("Query").setFocus()

        dialog.createPeer(toolkit, None)
        dialog.setVisible(True)
        self.search(self.query)

    def search(self, query):
        self.rows = []
        try:
            sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            sock.settimeout(0.5)
            sock.connect((_tcp_server(), _tcp_port()))
            sock.sendall(("search\n%s\n" % query).encode("utf-8"))
            data = b""
            while True:
                chunk = sock.recv(4096)
                if not chunk:
                    break
                data += chunk
            sock.close()
        except Exception as error:
            self._set_status("Stenora is not responding: %s" % error)
            return

        for line in data.decode("utf-8").splitlines():
            if "\t" not in line:
                continue
            timestamp, words = line.split("\t", 1)
            self.rows.append((timestamp, words))

        control = self.dialog.getControl("Results")
        control.removeItems(0, control.getItemCount())
        for index, row in enumerate(self.rows):
            control.addItem("%s %s" % row, index)
        if self.rows:
            self._set_status("%d sentence(s)" % len(self.rows))
        else:
            self._set_status("Nothing found")

    def _set_status(self, text):
        try:
            self.dialog.getControl("Status").setLabel(text)
        except Exception:
            pass

    def itemStateChanged(self, event):
        position = event.Source.getSelectedItemPos()
        if position < 0 or position >= len(self.rows):
            return
        seconds = timestamp_seconds(self.rows[position][0])
        if seconds is not None:
            _send("seek%d\n" % max(0, seconds - 5))
        try:
            self.dialog.dispose()
        except Exception:
            pass


class ActionListener(unohelper.Base, XActionListener):
    def __init__(self, parent):
        self.parent = parent

    def actionPerformed(self, event):
        if event.ActionCommand == "Quit":
            try:
                self.parent.dialog.dispose()
            except Exception:
                pass
        elif event.ActionCommand == "Search":
            self.parent.search(self.parent.dialog.getControl("Query").getText())


class KeyListener(unohelper.Base, XKeyListener):
    def __init__(self, parent):
        self.parent = parent

    def keyPressed(self, event):
        if event.KeyCode == Key.RETURN:
            self.parent.search(self.parent.dialog.getControl("Query").getText())

    def keyReleased(self, event):
        pass


def timestamp_seconds(value):
    """Turn the stored `MM:SS` or `HH:MM:SS` text into whole seconds."""
    value = value.strip()
    if value.count(":") == 1:
        hours = "00"
        minutes, seconds = value.split(":")
    elif value.count(":") == 2:
        hours, minutes, seconds = value.split(":")
    else:
        return None
    seconds = seconds[:2]
    try:
        hours = int(hours)
        minutes = int(minutes)
        seconds = int(seconds)
    except ValueError:
        return None
    if hours > 23 or minutes > 59 or seconds > 59:
        return None
    return hours * 3600 + minutes * 60 + seconds


def _current_media():
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.settimeout(0.5)
        sock.connect((_tcp_server(), _tcp_port()))
        sock.sendall(b"filename\n")
        data = b""
        while b"\n" not in data:
            chunk = sock.recv(512)
            if not chunk:
                break
            data += chunk
        sock.close()
        return data.decode("utf-8").splitlines()[0]
    except Exception:
        return ""


def _send(command):
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.settimeout(0.5)
        sock.connect((_tcp_server(), _tcp_port()))
        sock.sendall(command.encode("utf-8"))
        sock.close()
    except Exception:
        pass


def _sql_like(text):
    # Keep the reference's wildcard semantics: quote characters become the
    # single-character wildcard, and %/_ in the selection stay wildcards.
    for quote in ('"', "“", "”", "'", "`", "’"):
        text = text.replace(quote, "_")
    return text


def _tcp_server():
    return os.environ.get("STENORA_SERVER", "localhost")


def _tcp_port():
    return int(os.environ.get("STENORA_PORT", "5005"))


g_exportedScripts = (stenora_SentenceSearch,)
