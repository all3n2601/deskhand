// A tiny WinForms window for the Windows UI Automation check.
// Compile with the .NET Framework csc so the process name is deskhand-fixture, not powershell.
using System;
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
    readonly Label status;

    public Fixture() {
        Text = "deskhand-fixture";
        Width = 280;
        Height = 240;
        var name = new TextBox { AccessibleName = "Name", Left = 8, Top = 8, Width = 240 };
        var password = new TextBox {
            AccessibleName = "Password",
            UseSystemPasswordChar = true,
            Text = "hunter2",
            Left = 8,
            Top = 36,
            Width = 240,
        };
        var notes = new TextBox {
            AccessibleName = "Notes",
            Multiline = true,
            Left = 8,
            Top = 64,
            Width = 240,
            Height = 60,
        };
        status = new Label { Text = "idle", AccessibleName = "idle", Left = 8, Top = 132, AutoSize = true };
        var save = new Button { Text = "Save", Left = 8, Top = 160 };
        save.Click += delegate {
            status.Text = "clicked";
            status.AccessibleName = "clicked";
        };
        var ghost = new Button { Text = "Ghost", Visible = false };
        Controls.Add(name);
        Controls.Add(password);
        Controls.Add(notes);
        Controls.Add(status);
        Controls.Add(save);
        Controls.Add(ghost);
        Shown += delegate { Activate(); };
    }
}
