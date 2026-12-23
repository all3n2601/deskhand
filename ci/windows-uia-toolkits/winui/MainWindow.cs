// WinUI 3 fixture for the Windows toolkit matrix: a name field, a password field, a status label, three buttons, a
// 300-row ListView and a 200-row ListView laid out as a table, both much taller than the 150 px they sit in, and a
// modal ContentDialog "Confirm" (WinUI's dialog is a popup inside the window, not a top-level window of its own).
// Built in code: the same names as every other fixture (ci/windows-uia-toolkits/).
using System;
using System.Collections.Generic;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Fixture
{
    public sealed class MainWindow : Window
    {
        const int ListRows = 300;
        const int TableRows = 200;

        public MainWindow()
        {
            Title = "fixture";
            AppWindow.Resize(new Windows.Graphics.SizeInt32(560, 700));
            var panel = new StackPanel { Padding = new Thickness(8), Spacing = 6 };

            var name = new TextBox();
            AutomationProperties.SetName(name, "Name");
            var password = new PasswordBox { Password = "hunter2" };
            AutomationProperties.SetName(password, "Password");
            var status = new TextBlock { Text = "idle" };

            var save = new Button { Content = "Save" };
            var scroll = new Button { Content = "Scroll to end" };
            var open = new Button { Content = "Open dialog" };
            var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            buttons.Children.Add(save);
            buttons.Children.Add(scroll);
            buttons.Children.Add(open);

            var rows = new List<string>();
            for (int i = 0; i < ListRows; i++) rows.Add("Row " + i);
            var list = new ListView { ItemsSource = rows, Height = 150, SelectionMode = ListViewSelectionMode.None };
            AutomationProperties.SetName(list, "Items");

            var cells = new List<string>();
            for (int i = 0; i < TableRows; i++) cells.Add("Table row " + i);
            var table = new ListView { ItemsSource = cells, Height = 150, SelectionMode = ListViewSelectionMode.None };
            AutomationProperties.SetName(table, "Table");

            save.Click += delegate { status.Text = "clicked"; };
            scroll.Click += delegate
            {
                list.ScrollIntoView(rows[ListRows - 1]);
                table.ScrollIntoView(cells[TableRows - 1]);
            };
            open.Click += async delegate
            {
                var dialog = new ContentDialog { Title = "Confirm", Content = "Really?", PrimaryButtonText = "OK", XamlRoot = panel.XamlRoot };
                await dialog.ShowAsync();
            };

            foreach (UIElement c in new UIElement[] { name, password, status, buttons, list, table }) panel.Children.Add(c);
            Content = panel;
        }
    }
}
