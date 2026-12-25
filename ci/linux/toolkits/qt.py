#!/usr/bin/env python3
"""Qt fixture for the toolkit matrix: the same widgets and names as gtk3.py, with QListWidget for the
list and QTableWidget for the table. PyQt6 by default; QT_API=pyqt5 runs the same window on Qt 5 (PyQt5), which
did not register on the bus on Ubuntu 24.04 (docs/conformance.md)."""
import os
import sys

if os.environ.get("QT_API") == "pyqt5":
    from PyQt5.QtCore import QT_VERSION_STR
    from PyQt5.QtWidgets import (QApplication, QDialog, QLabel, QLineEdit, QListWidget, QPushButton, QTableWidget,
                                 QTableWidgetItem, QVBoxLayout, QWidget)
else:
    from PyQt6.QtCore import QT_VERSION_STR
    from PyQt6.QtWidgets import (QApplication, QDialog, QLabel, QLineEdit, QListWidget, QPushButton, QTableWidget,
                                 QTableWidgetItem, QVBoxLayout, QWidget)

PASSWORD = getattr(QLineEdit, "Password", None) or QLineEdit.EchoMode.Password  # PyQt5 also has the unscoped name

LIST_ROWS = int(os.environ.get("LIST_ROWS", "300"))
TABLE_ROWS = int(os.environ.get("TABLE_ROWS", "200"))

print(f"qt-version: {QT_VERSION_STR}", file=sys.stderr, flush=True)
app = QApplication(sys.argv[:1])
app.setApplicationName("deskhand-fixture")

win = QWidget()
win.setWindowTitle("fixture")
win.resize(560, 760)
lay = QVBoxLayout(win)

name = QLineEdit()
name.setAccessibleName("Name")

pw = QLineEdit()
pw.setEchoMode(PASSWORD)
pw.setText("hunter2")
pw.setAccessibleName("Password")

status = QLabel("idle")

save = QPushButton("Save")
save.clicked.connect(lambda: status.setText("clicked"))

items = QListWidget()
items.setAccessibleName("Items")
items.addItems([f"Row {i}" for i in range(LIST_ROWS)])
items.setFixedHeight(150)

table = QTableWidget(TABLE_ROWS, 2)
table.setAccessibleName("Table")
table.setHorizontalHeaderLabels(["Name", "Value"])
for r in range(TABLE_ROWS):
    table.setItem(r, 0, QTableWidgetItem(f"Table row {r}"))
    table.setItem(r, 1, QTableWidgetItem(f"Value {r}"))
table.setFixedHeight(150)


def scroll_to_end():
    for view in (items, table):
        bar = view.verticalScrollBar()
        bar.setValue(bar.maximum())


scroll = QPushButton("Scroll to end")
scroll.clicked.connect(scroll_to_end)


def open_dialog():
    d = QDialog(win)
    d.setWindowTitle("Confirm")
    dl = QVBoxLayout(d)
    dl.addWidget(QLabel("Really?"))
    ok = QPushButton("OK")
    ok.clicked.connect(d.accept)
    dl.addWidget(ok)
    d.open()


opener = QPushButton("Open dialog")
opener.clicked.connect(open_dialog)

widgets = (name, pw, status, save, scroll, opener, items) + ((table,) if TABLE_ROWS > 0 else ())
for w in widgets:
    lay.addWidget(w)
win.show()
sys.exit(app.exec() if hasattr(app, "exec") else app.exec_())
