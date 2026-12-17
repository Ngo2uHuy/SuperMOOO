using System.Globalization;
using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using Wpf.Ui.Controls;

namespace SuperMOOO.App.Features.S16;

[SettingsSection("screens", "Màn chức năng", 6)]
public partial class ScreensSection : UserControl
{
    public ScreensSection(ScreenRegistry screens, ScreenVisibility visibility, IDialogService dialogs)
    {
        InitializeComponent();
        foreach (var group in screens.All.GroupBy(s => s.Category))
        {
            var panel = new StackPanel();
            panel.Children.Add(new System.Windows.Controls.TextBlock
            {
                Text = group.Key[..1] + group.Key[1..].ToLower(CultureInfo.CurrentCulture), Style = (Style)FindResource("CardTitle")
            });
            foreach (var screen in group)
            {
                var toggle = new ToggleSwitch
                {
                    Content = screen.Title, ToolTip = $"{screen.Id} · {screen.Description}", Margin = new Thickness(0, 0, 0, 10),
                    IsChecked = visibility.IsVisible(screen.Id), IsEnabled = !ScreenVisibility.IsLocked(screen.Id)
                };
                toggle.Click += async (_, _) =>
                {
                    var visible = toggle.IsChecked == true;
                    try
                    {
                        await visibility.SetVisibleAsync(screen.Id, visible);
                    }
                    catch (Exception ex)
                    {
                        toggle.IsChecked = !visible;
                        dialogs.Error("Không lưu được cấu hình màn chức năng: " + ex.Message);
                    }
                };
                panel.Children.Add(toggle);
            }
            Groups.Children.Add(new Card { Style = (Style)FindResource("Section"), Content = panel });
        }
    }
}
