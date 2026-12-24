// WinForms fixture for the Windows toolkit matrix (ci/windows-uia-toolkits.ps1, docs/conformance.md).
// Win32's common-controls ListView (300 rows) and WinForms' DataGridView (200 rows) are the two scroll areas, both much taller than
// the 150 px they sit in; plus a name field, a password field, a status label, three buttons and a modal dialog "Confirm".
// Every toolkit's fixture exposes the same names, so one driver (ci/linux/toolkit_check.py) checks them all.
// Compile with the .NET Framework csc so the process is deskhand-fixture:
//   csc /target:winexe /out:deskhand-fixture.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll fixture.cs
using System;
using System.Drawing;
using System.Windows.Forms;

static class Program {
    [STAThread]
    static void Main() {
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        Application.Run(new Fixture());
    }
}

sealed class Fixture : Form {
    const int ListRows = 300;
    const int TableRows = 200;

    public Fixture() {
        Text = "fixture";
        ClientSize = new Size(560, 640);
        var name = new TextBox { AccessibleName = "Name", Left = 8, Top = 8, Width = 300 };
        var password = new TextBox { AccessibleName = "Password", UseSystemPasswordChar = true, Text = "hunter2", Left = 8, Top = 36, Width = 300 };
        var status = new Label { Text = "idle", Left = 8, Top = 64, AutoSize = true };
        var save = new Button { Text = "Save", Left = 8, Top = 90 };
        var scroll = new Button { Text = "Scroll to end", Left = 100, Top = 90, Width = 100 };
        var open = new Button { Text = "Open dialog", Left = 210, Top = 90, Width = 100 };

        var list = new ListView { Left = 8, Top = 124, Width = 400, Height = 150, View = View.Details, FullRowSelect = true, HeaderStyle = ColumnHeaderStyle.None, AccessibleName = "Items" };
        list.Columns.Add("Item", 360);
        for (int i = 0; i < ListRows; i++) list.Items.Add(new ListViewItem("Row " + i));

        var table = new DataGridView {
            Left = 8, Top = 290, Width = 400, Height = 150, AccessibleName = "Table",
            AllowUserToAddRows = false, RowHeadersVisible = false, ReadOnly = true,
            ColumnCount = 2,
        };
        table.Columns[0].Name = "Name";
        table.Columns[1].Name = "Value";
        for (int i = 0; i < TableRows; i++) table.Rows.Add("Table row " + i, "Value " + i);

        save.Click += delegate { status.Text = "clicked"; };
        scroll.Click += delegate {
            list.EnsureVisible(ListRows - 1);
            table.FirstDisplayedScrollingRowIndex = TableRows - 1;
        };
        // BeginInvoke: a modal dialog's own message loop must not run inside the click that UI Automation's Invoke is waiting on
        open.Click += delegate {
            BeginInvoke(new Action(delegate {
                using (var d = new Form { Text = "Confirm", ClientSize = new Size(240, 100), StartPosition = FormStartPosition.CenterParent, FormBorderStyle = FormBorderStyle.FixedDialog, MinimizeBox = false, MaximizeBox = false }) {
                    var ok = new Button { Text = "OK", Left = 8, Top = 50, DialogResult = DialogResult.OK };
                    d.Controls.Add(new Label { Text = "Really?", Left = 8, Top = 12, AutoSize = true });
                    d.Controls.Add(ok);
                    d.AcceptButton = ok;
                    d.ShowDialog(this);
                }
            }));
        };

        foreach (Control c in new Control[] { name, password, status, save, scroll, open, list, table }) Controls.Add(c);
        Shown += delegate { Activate(); };
    }
}
