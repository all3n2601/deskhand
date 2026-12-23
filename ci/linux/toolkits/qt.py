#!/usr/bin/env python3
"""Qt fixture for the toolkit matrix: the same widgets and names as gtk3.py, with QListWidget for the
list and QTableWidget for the table. `qt.py qt5` uses PyQt5, `qt.py qt6` PyQt6 (both from apt)."""
import sys

which = sys.argv[1] if len(sys.argv) > 1 else "qt6"
if which == "qt5":
    from PyQt5.QtWidgets import (QApplication, QDialog, QLabel, QLineEdit, QListWidget, QPushButton, QTableWidget,
                                 QTableWidgetItem, QVBoxLayout, QWidget)
    PASSWORD = QLineEdit.Password
else:
    from PyQt6.QtWidgets import (QApplication, QDialog, QLabel, QLineEdit, QListWidget, QPushButton, QTableWidget,
                                 QTableWidgetItem, QVBoxLayout, QWidget)
    PASSWORD = QLineEdit.EchoMode.Password

LIST_ROWS = 300
TABLE_ROWS = 200

app = QApplication(sys.argv[:1])
app.setApplicationName("deskhand-fixture")
app.setApplicationDisplayName("deskhand-fixture")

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

for w in (name, pw, status, save, scroll, opener, items, table):
    lay.addWidget(w)
win.show()
sys.exit((getattr(app, "exec", None) or app.exec_)())
