#!/usr/bin/env python3
"""GTK3 fixture for the toolkit matrix (see ci/linux-atspi-toolkits.sh and docs/conformance.md).

One window with a name field, a password field, a status label, three buttons, a 300-row list
(Gtk.ListBox) and a 200-row table (Gtk.TreeView) that are both much taller than their scroll areas,
and a modal dialog. Every toolkit's fixture exposes the same names, so one driver checks them all.
"""
import os
import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

GLib.set_prgname("deskhand-fixture")
GLib.set_application_name("deskhand-fixture")
print(f"gtk-version: {Gtk.get_major_version()}.{Gtk.get_minor_version()}.{Gtk.get_micro_version()}", file=sys.stderr, flush=True)

LIST_ROWS = int(os.environ.get("LIST_ROWS", "300"))
TABLE_ROWS = int(os.environ.get("TABLE_ROWS", "200"))

win = Gtk.Window(title="fixture")
win.set_default_size(560, 760)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)

name = Gtk.Entry()
name.get_accessible().set_name("Name")

pw = Gtk.Entry()
pw.set_visibility(False)
pw.set_text("hunter2")
pw.get_accessible().set_name("Password")

status = Gtk.Label(label="idle")

save = Gtk.Button(label="Save")
save.connect("clicked", lambda _b: status.set_text("clicked"))

listbox = Gtk.ListBox()
listbox.get_accessible().set_name("Items")
for i in range(LIST_ROWS):
    listbox.add(Gtk.Label(label=f"Row {i}", xalign=0))
list_sw = Gtk.ScrolledWindow()
list_sw.set_size_request(-1, 150)
list_sw.add(listbox)

store = Gtk.ListStore(str, str)
for i in range(TABLE_ROWS):
    store.append([f"Table row {i}", f"Value {i}"])
table = Gtk.TreeView(model=store)
table.get_accessible().set_name("Table")
for n, title in enumerate(("Name", "Value")):
    table.append_column(Gtk.TreeViewColumn(title, Gtk.CellRendererText(), text=n))
table_sw = Gtk.ScrolledWindow()
table_sw.set_size_request(-1, 150)
table_sw.add(table)


def scroll_to_end(_b):
    for sw in (list_sw, table_sw):
        adj = sw.get_vadjustment()
        adj.set_value(adj.get_upper() - adj.get_page_size())


scroll = Gtk.Button(label="Scroll to end")
scroll.connect("clicked", scroll_to_end)


def open_dialog(_b):
    d = Gtk.Dialog(title="Confirm", transient_for=win, modal=True)
    d.get_content_area().add(Gtk.Label(label="Really?"))
    d.add_button("OK", Gtk.ResponseType.OK)
    d.connect("response", lambda dlg, _r: dlg.destroy())
    d.show_all()


opener = Gtk.Button(label="Open dialog")
opener.connect("clicked", open_dialog)

for w in (name, pw, status, save, scroll, opener):
    box.pack_start(w, False, False, 0)
box.pack_start(list_sw, False, False, 0)
if TABLE_ROWS > 0:
    box.pack_start(table_sw, False, False, 0)
win.add(box)
win.connect("destroy", Gtk.main_quit)
win.show_all()
Gtk.main()
