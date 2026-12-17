using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;
using Wpf.Ui.Controls;
using TextBlock = System.Windows.Controls.TextBlock;

namespace SuperMOOO.App.Shell;

/// <summary>
/// Thông báo nhỏ ở góc dưới phải vùng làm việc cho lúc app ẩn xuống khay/thu nhỏ (NotifyIcon của WPF-UI không có balloon).
/// Không giành focus; tự đóng sau vài giây (dừng đếm khi rê chuột); bấm vào thì mở lại cửa sổ chính và màn sở hữu tác vụ. Chỉ gọi trên Dispatcher UI.
/// </summary>
public sealed class DesktopToast : Window
{
    private const int MaxVisible = 3;
    private const double EdgeGap = 12;
    private static readonly TimeSpan Lifetime = TimeSpan.FromSeconds(8);
    private static readonly List<DesktopToast> Open = [];

    private readonly DispatcherTimer _timer = new() { Interval = Lifetime };

    private DesktopToast(string title, string message, bool success, string? screenId)
    {
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        Topmost = true;
        ShowActivated = false;
        ShowInTaskbar = false;
        Width = 340;
        SizeToContent = SizeToContent.Height;
        WindowStartupLocation = WindowStartupLocation.Manual;
        Cursor = Cursors.Hand;
        this.SetResourceReference(BackgroundProperty, "CardBackground");

        var icon = new SymbolIcon { Symbol = success ? SymbolRegular.CheckmarkCircle24 : SymbolRegular.ErrorCircle24, Filled = true, FontSize = 24, VerticalAlignment = VerticalAlignment.Top };
        icon.Foreground = success ? new SolidColorBrush(Color.FromRgb(0x2E, 0x9E, 0x5B)) : new SolidColorBrush(Color.FromRgb(0xD1, 0x3B, 0x3B));

        var titleText = new TextBlock { Text = title, FontWeight = FontWeights.SemiBold, TextTrimming = TextTrimming.CharacterEllipsis };
        titleText.SetResourceReference(TextBlock.ForegroundProperty, "TextFillColorPrimaryBrush");
        var body = new TextBlock { Text = message, TextWrapping = TextWrapping.Wrap, MaxHeight = 80, TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(0, 2, 0, 0) };
        body.SetResourceReference(TextBlock.ForegroundProperty, "TextFillColorSecondaryBrush");

        var texts = new StackPanel { Margin = new Thickness(10, 0, 0, 0) };
        texts.Children.Add(titleText);
        texts.Children.Add(body);
        var row = new DockPanel { Margin = new Thickness(14) };
        DockPanel.SetDock(icon, Dock.Left);
        row.Children.Add(icon);
        row.Children.Add(texts);

        var border = new Border { BorderThickness = new Thickness(1), Child = row };
        border.SetResourceReference(Border.BorderBrushProperty, "CardBorderBrush");
        Content = border;

        _timer.Tick += (_, _) => Close();
        MouseEnter += (_, _) => _timer.Stop();
        MouseLeave += (_, _) => _timer.Start();
        MouseLeftButtonUp += (_, _) =>
        {
            Close();
            (Application.Current as App)?.OpenScreen(screenId);
        };
        Closed += (_, _) =>
        {
            _timer.Stop();
            Open.Remove(this);
            Arrange();
        };
    }

    public static void Show(string title, string message, bool success, string? screenId = null)
    {
        while (Open.Count >= MaxVisible) Open[0].Close();
        var toast = new DesktopToast(title, message, success, screenId);
        Open.Add(toast);
        toast.Show();
        toast.UpdateLayout();
        Arrange();
        toast._timer.Start();
    }

    // Xếp từ dưới lên: thông báo mới nhất sát đáy, cũ hơn nằm trên.
    private static void Arrange()
    {
        var area = SystemParameters.WorkArea;
        var bottom = area.Bottom - EdgeGap;
        for (var i = Open.Count - 1; i >= 0; i--)
        {
            var t = Open[i];
            t.Left = area.Right - t.Width - EdgeGap;
            t.Top = bottom - t.ActualHeight;
            bottom -= t.ActualHeight + 8;
        }
    }
}
