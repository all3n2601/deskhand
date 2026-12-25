#!/usr/bin/env python3
"""GTK4 fixture for the toolkit matrix: the same widgets and names as gtk3.py, in GTK4 terms
(Gtk.ListBox for the list, Gtk.ColumnView for the table, a plain Gtk.Window for the dialog)."""
import os
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, GObject, Gtk  # noqa: E402

# another name lets it run beside the GTK3 fixture (the sandbox smoke test, docker/smoke.sh); CI keeps the default
NAME = os.environ.get("DH_FIXTURE_NAME", "deskhand-fixture")
GLib.set_prgname(NAME)
GLib.set_application_name(NAME)
print(f"gtk-version: {Gtk.get_major_version()}.{Gtk.get_minor_version()}.{Gtk.get_micro_version()}", file=sys.stderr, flush=True)

LIST_ROWS = int(os.environ.get("LIST_ROWS", "300"))
TABLE_ROWS = int(os.environ.get("TABLE_ROWS", "200"))


class Row(GObject.Object):
    def __init__(self, a, b):
        super().__init__()
        self.a = a
        self.b = b


def label_of(widget, text):
    widget.update_property([Gtk.AccessibleProperty.LABEL], [text])


def column_factory(attr):
    f = Gtk.SignalListItemFactory()
    f.connect("setup", lambda _f, li: li.set_child(Gtk.Label(xalign=0)))
    f.connect("bind", lambda _f, li: li.get_child().set_label(getattr(li.get_item(), attr)))
    return f


def on_activate(app):
    win = Gtk.ApplicationWindow(application=app, title="fixture")
    win.set_default_size(560, 760)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)

    name = Gtk.Entry()
    label_of(name, "Name")

    pw = Gtk.Entry()
    pw.set_visibility(False)
    pw.set_text("hunter2")
    label_of(pw, "Password")

    status = Gtk.Label(label="idle")

    save = Gtk.Button(label="Save")
    save.connect("clicked", lambda _b: status.set_text("clicked"))

    listbox = Gtk.ListBox()
    label_of(listbox, "Items")
    for i in range(LIST_ROWS):
        listbox.append(Gtk.Label(label=f"Row {i}", xalign=0))
    list_sw = Gtk.ScrolledWindow()
    list_sw.set_size_request(-1, 150)
    list_sw.set_child(listbox)

    model = Gio.ListStore(item_type=Row)
    for i in range(TABLE_ROWS):
        model.append(Row(f"Table row {i}", f"Value {i}"))
    table = Gtk.ColumnView(model=Gtk.SingleSelection(model=model))
    label_of(table, "Table")
    table.append_column(Gtk.ColumnViewColumn(title="Name", factory=column_factory("a")))
    table.append_column(Gtk.ColumnViewColumn(title="Value", factory=column_factory("b")))
    table_sw = Gtk.ScrolledWindow()
    table_sw.set_size_request(-1, 150)
    table_sw.set_child(table)

    def scroll_to_end(_b):
        for sw in (list_sw, table_sw):
            adj = sw.get_vadjustment()
            adj.set_value(adj.get_upper() - adj.get_page_size())

    scroll = Gtk.Button(label="Scroll to end")
    scroll.connect("clicked", scroll_to_end)

    def open_dialog(_b):
        d = Gtk.Window(title="Confirm", transient_for=win, modal=True)
        dbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        dbox.append(Gtk.Label(label="Really?"))
        ok = Gtk.Button(label="OK")
        ok.connect("clicked", lambda _b: d.destroy())
        dbox.append(ok)
        d.set_child(dbox)
        d.present()

    opener = Gtk.Button(label="Open dialog")
    opener.connect("clicked", open_dialog)

    widgets = (name, pw, status, save, scroll, opener, list_sw) + ((table_sw,) if TABLE_ROWS > 0 else ())
    for w in widgets:
        box.append(w)
    win.set_child(box)
    win.present()


app = Gtk.Application(application_id="org.deskhand.fixture")
app.connect("activate", on_activate)
sys.exit(app.run(None))
