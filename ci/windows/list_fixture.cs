// Minimal WinForms large-list fixture for the Windows UIA benchmark and row-folding checks (R5.3, R2.11).
// Compile with .NET Framework csc.exe so the process name is deskhand-list-fixture.
// Usage: deskhand-list-fixture.exe [--rows N] [--scroll-end] [--kind listview|listbox]
using System;
using System.Windows.Forms;

static class Program {
    [STAThread]
    static void Main(string[] args) {
        int rows = 300;
        bool scrollEnd = false;
        string kind = "listview";
        for (int i = 0; i < args.Length; i++) {
            if (args[i] == "--rows" && i + 1 < args.Length) {
                int.TryParse(args[++i], out rows);
            } else if (args[i] == "--scroll-end") {
                scrollEnd = true;
            } else if (args[i] == "--kind" && i + 1 < args.Length) {
                kind = args[++i];
            }
        }
        if (rows < 0) rows = 0;
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        Application.Run(new ListFixture(rows, scrollEnd, kind));
    }
}

sealed class ListFixture : Form {
    public ListFixture(int rows, bool scrollEnd, string kind) {
        Text = "deskhand-list-fixture";
        Width = 520;
        Height = 420;

        if (kind == "listbox") {
            var lb = new ListBox {
                AccessibleName = "Items",
                Dock = DockStyle.Fill,
                IntegralHeight = false,
            };
            lb.BeginUpdate();
            var items = new object[rows];
            for (int i = 0; i < rows; i++) {
                items[i] = "Row " + i;
            }
            if (rows > 0) lb.Items.AddRange(items);
            lb.EndUpdate();
            Controls.Add(lb);
            Shown += delegate {
                Activate();
                if (scrollEnd && rows > 0) {
                    lb.TopIndex = rows - 1;
                }
            };
            return;
        }

        var lv = new ListView {
            AccessibleName = "Items",
            View = View.Details,
            FullRowSelect = true,
            Dock = DockStyle.Fill,
            HeaderStyle = ColumnHeaderStyle.Nonclickable,
        };
        lv.Columns.Add("Name", 260);
        lv.Columns.Add("Value", 200);
        lv.BeginUpdate();
        var lvItems = new ListViewItem[rows];
        for (int i = 0; i < rows; i++) {
            lvItems[i] = new ListViewItem(new[] { "Row " + i, "Value " + i });
        }
        if (rows > 0) lv.Items.AddRange(lvItems);
        lv.EndUpdate();
        Controls.Add(lv);
        Shown += delegate {
            Activate();
            if (scrollEnd && rows > 0) {
                lv.EnsureVisible(rows - 1);
            }
        };
    }
}
