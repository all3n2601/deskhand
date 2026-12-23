#!/usr/bin/env python3
"""A tiny GTK3 app for testing the AT-SPI backend: a name field, a password field, a multi-line
notes view, a Save button that changes a label, and a hidden-until-needed button."""
import os

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

# a second copy under another name stands for "another app" in the focus-watch check (ci/linux-atspi-test.sh)
NAME = os.environ.get("DH_FIXTURE_NAME", "deskhand-fixture")
GLib.set_prgname(NAME)
GLib.set_application_name(NAME)

win = Gtk.Window(title="fixture")
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)

name = Gtk.Entry()
name.get_accessible().set_name("Name")

pw = Gtk.Entry()
pw.set_visibility(False)
pw.set_text("hunter2")
pw.get_accessible().set_name("Password")

notes = Gtk.TextView()
notes.get_accessible().set_name("Notes")

status = Gtk.Label(label="idle")

save = Gtk.Button(label="Save")
save.connect("clicked", lambda _b: status.set_text("clicked"))

hidden = Gtk.Button(label="Ghost")  # never shown: must not appear in the tree

for w in (name, pw, notes, status, save):
    box.pack_start(w, False, False, 0)
win.add(box)
win.connect("destroy", Gtk.main_quit)
win.show_all()
Gtk.main()
