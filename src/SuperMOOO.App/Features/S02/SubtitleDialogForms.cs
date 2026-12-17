using System.Windows;
using System.Windows.Controls;

namespace SuperMOOO.App.Features.S02;

/// <summary>Nội dung hộp "Tìm và thay thế"; VM đọc giá trị và cập nhật số chỗ khớp qua <see cref="SetCount"/>.</summary>
internal sealed class FindReplaceForm
{
    private readonly TextBox _find = new();
    private readonly TextBox _with = new();
    private readonly ComboBox _scope = new() { ItemsSource = new[] { "Cả hai", "Lời gốc", "Bản dịch" }, SelectedIndex = 0 };
    private readonly CheckBox _case = new() { Content = "Phân biệt hoa thường", Margin = new Thickness(0, 12, 0, 0) };
    private readonly TextBlock _info = new() { Opacity = 0.7, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 12, 0, 0) };
    private readonly bool _hasTranslation;

    public FrameworkElement Content { get; }
    public event Action? Changed;

    public FindReplaceForm(bool hasTranslation)
    {
        _hasTranslation = hasTranslation;
        var panel = new StackPanel { MinWidth = 480 };
        panel.Children.Add(new TextBlock { Text = "Tìm", Margin = new Thickness(0, 0, 0, 4) });
        panel.Children.Add(_find);
        panel.Children.Add(new TextBlock { Text = "Thay bằng (để trống = xoá chuỗi tìm được)", Margin = new Thickness(0, 12, 0, 4) });
        panel.Children.Add(_with);
        if (hasTranslation)
        {
            panel.Children.Add(new TextBlock { Text = "Áp dụng cho", Margin = new Thickness(0, 12, 0, 4) });
            panel.Children.Add(_scope);
        }

        panel.Children.Add(_case);
        panel.Children.Add(_info);
        _find.TextChanged += (_, _) => Changed?.Invoke();
        _with.TextChanged += (_, _) => Changed?.Invoke();
        _scope.SelectionChanged += (_, _) => Changed?.Invoke();
        _case.Click += (_, _) => Changed?.Invoke();
        Content = panel;
    }

    public string Find => _find.Text;
    public string With => _with.Text;
    public bool InText => !_hasTranslation || _scope.SelectedIndex != 2;
    public bool InTranslation => _hasTranslation && _scope.SelectedIndex != 1;
    public StringComparison Comparison => _case.IsChecked == true ? StringComparison.Ordinal : StringComparison.OrdinalIgnoreCase;

    public void SetCount(int total, int lines) =>
        _info.Text = Find.Length == 0 ? "" : total == 0 ? "Không có chỗ nào khớp." : $"Khớp {total} chỗ trong {lines} câu. Thay tất cả không hoàn tác được.";
}

/// <summary>Nội dung hộp "Dời thời gian": số giây + phạm vi (câu đã chọn hoặc từ câu số N đến hết).</summary>
internal sealed class ShiftForm
{
    private readonly TextBox _seconds = new() { Text = "0.5" };
    private readonly RadioButton _selected;
    private readonly RadioButton _from = new() { Content = "Từ câu số (đến hết)", GroupName = "shift" };
    private readonly TextBox _fromNumber = new() { Width = 80, HorizontalAlignment = HorizontalAlignment.Left };

    public FrameworkElement Content { get; }

    public ShiftForm(int selectedCount, int firstNumber, int total)
    {
        _selected = new RadioButton { Content = $"Các câu đã chọn ({selectedCount} câu)", GroupName = "shift", IsEnabled = selectedCount >= 2 };
        _fromNumber.Text = firstNumber.ToString();
        var panel = new StackPanel { MinWidth = 480 };
        panel.Children.Add(new TextBlock { Text = "Số giây (âm = sớm hơn)", Margin = new Thickness(0, 0, 0, 4) });
        panel.Children.Add(_seconds);
        panel.Children.Add(new TextBlock { Text = "Dời", Margin = new Thickness(0, 12, 0, 4) });
        panel.Children.Add(_selected);
        _from.Margin = new Thickness(0, 4, 0, 4);
        panel.Children.Add(_from);
        panel.Children.Add(_fromNumber);
        panel.Children.Add(new TextBlock
        {
            Text = $"Câu số từ 1 đến {total}; 1 = dời toàn bộ. Mốc không bao giờ xuống dưới 0.",
            Opacity = 0.7, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 4, 0, 0)
        });
        if (selectedCount >= 2) _selected.IsChecked = true; else _from.IsChecked = true;
        Content = panel;
    }

    public string Seconds => _seconds.Text;
    public bool OnlySelected => _selected.IsChecked == true;
    public string FromNumber => _fromNumber.Text;
}
