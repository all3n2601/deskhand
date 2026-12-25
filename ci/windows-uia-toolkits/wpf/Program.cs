// WPF fixture for the Windows toolkit matrix: one window with a name field, a password field, a status label, three
// buttons, a 300-row ListBox and a 200-row DataGrid (both virtualizing, both much taller than the 150 px they sit in)
// and a modal dialog "Confirm". Built in code, no XAML: the same names as every other fixture (ci/windows-uia-toolkits/).
using System;
using System.Collections.Generic;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Threading;

namespace Fixture
{
    public sealed class Row
    {
        public string Name { get; set; }
        public string Value { get; set; }
    }

    public static class Program
    {
        [STAThread]
        public static void Main()
        {
            new Application().Run(new Main());
        }
    }

    public sealed class Main : Window
    {
        // LIST_ROWS and TABLE_ROWS let bench/cache_bench.py time the same window at other sizes (R5.3); TABLE_ROWS=0 leaves the table out
        static readonly int ListRows = Rows("LIST_ROWS", 300);
        static readonly int TableRows = Rows("TABLE_ROWS", 200);

        static int Rows(string name, int fallback)
        {
            int n;
            return int.TryParse(Environment.GetEnvironmentVariable(name), out n) && n >= 0 ? n : fallback;
        }

        public Main()
        {
            Title = "fixture";
            Width = 560;
            Height = 700;
            var panel = new StackPanel { Margin = new Thickness(8) };

            var name = new TextBox { Margin = new Thickness(0, 0, 0, 6) };
            AutomationProperties.SetName(name, "Name");
            var password = new PasswordBox { Password = "hunter2", Margin = new Thickness(0, 0, 0, 6) };
            AutomationProperties.SetName(password, "Password");
            var status = new TextBlock { Text = "idle", Margin = new Thickness(0, 0, 0, 6) };

            var save = new Button { Content = "Save", Padding = new Thickness(8, 2, 8, 2), Margin = new Thickness(0, 0, 6, 0) };
            var scroll = new Button { Content = "Scroll to end", Padding = new Thickness(8, 2, 8, 2), Margin = new Thickness(0, 0, 6, 0) };
            var open = new Button { Content = "Open dialog", Padding = new Thickness(8, 2, 8, 2) };
            var buttons = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 6) };
            buttons.Children.Add(save);
            buttons.Children.Add(scroll);
            buttons.Children.Add(open);

            var rows = new List<string>();
            for (int i = 0; i < ListRows; i++) rows.Add("Row " + i);
            var list = new ListBox { ItemsSource = rows, Height = 150, Margin = new Thickness(0, 0, 0, 6) };
            AutomationProperties.SetName(list, "Items");

            var cells = new List<Row>();
            for (int i = 0; i < TableRows; i++) cells.Add(new Row { Name = "Table row " + i, Value = "Value " + i });
            var table = new DataGrid { ItemsSource = cells, Height = 150, IsReadOnly = true, CanUserAddRows = false };
            AutomationProperties.SetName(table, "Table");

            save.Click += delegate { status.Text = "clicked"; };
            scroll.Click += delegate
            {
                if (ListRows > 0) list.ScrollIntoView(rows[ListRows - 1]);
                if (TableRows > 0) table.ScrollIntoView(cells[TableRows - 1]);
            };
            // BeginInvoke: the dialog's own message loop must not run inside the click that UI Automation's Invoke is waiting on
            open.Click += delegate
            {
                Dispatcher.BeginInvoke(new Action(delegate
                {
                    var ok = new Button { Content = "OK", IsDefault = true, Padding = new Thickness(12, 2, 12, 2), Margin = new Thickness(0, 8, 0, 0) };
                    var body = new StackPanel { Margin = new Thickness(12) };
                    body.Children.Add(new TextBlock { Text = "Really?" });
                    body.Children.Add(ok);
                    var dialog = new Window { Title = "Confirm", Owner = this, Content = body, SizeToContent = SizeToContent.WidthAndHeight, WindowStartupLocation = WindowStartupLocation.CenterOwner, ResizeMode = ResizeMode.NoResize };
                    ok.Click += delegate { dialog.Close(); };
                    dialog.ShowDialog();
                }), DispatcherPriority.Normal);
            };

            foreach (UIElement c in new UIElement[] { name, password, status, buttons, list }) panel.Children.Add(c);
            if (TableRows > 0) panel.Children.Add(table);
            Content = panel;
            ContentRendered += delegate { Activate(); };
        }
    }
}
