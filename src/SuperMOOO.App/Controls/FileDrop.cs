using System.Windows;
using System.Windows.Controls;

namespace SuperMOOO.App.Controls;

/// <summary>`c:FileDrop.IsEnabled="True"` trên TextBox: kéo-thả file/thư mục vào thì điền đường dẫn đầu tiên.</summary>
public static class FileDrop
{
    public static readonly DependencyProperty IsEnabledProperty = DependencyProperty.RegisterAttached("IsEnabled", typeof(bool), typeof(FileDrop),
        new PropertyMetadata(false, OnChanged));

    public static bool GetIsEnabled(DependencyObject d) => (bool)d.GetValue(IsEnabledProperty);
    public static void SetIsEnabled(DependencyObject d, bool value) => d.SetValue(IsEnabledProperty, value);

    public static string[]? Paths(DragEventArgs e) => e.Data.GetData(DataFormats.FileDrop) as string[];

    /// <summary>Thả nhiều file thì ghi tất cả (ngăn bằng " | ") thay vì chỉ file đầu: dùng cho tệp nguồn chạy hàng loạt.</summary>
    public static readonly DependencyProperty MultipleProperty = DependencyProperty.RegisterAttached("Multiple", typeof(bool), typeof(FileDrop),
        new PropertyMetadata(false));

    public static bool GetMultiple(DependencyObject d) => (bool)d.GetValue(MultipleProperty);
    public static void SetMultiple(DependencyObject d, bool value) => d.SetValue(MultipleProperty, value);

    /// <summary>Chỉ nhận file có phần mở rộng trong danh sách (vd. ".mp4;.mov"); rỗng thì nhận mọi file/thư mục.</summary>
    public static readonly DependencyProperty ExtensionsProperty = DependencyProperty.RegisterAttached("Extensions", typeof(string), typeof(FileDrop),
        new PropertyMetadata(""));

    public static string GetExtensions(DependencyObject d) => (string)d.GetValue(ExtensionsProperty);
    public static void SetExtensions(DependencyObject d, string value) => d.SetValue(ExtensionsProperty, value);

    private static string[] Accepted(TextBox box, string[] paths)
    {
        var filter = GetExtensions(box);
        if (filter.Length == 0) return paths;
        var allowed = filter.Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        return [.. paths.Where(p => allowed.Contains(System.IO.Path.GetExtension(p), StringComparer.OrdinalIgnoreCase))];
    }

    private static void OnChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is not TextBox box || e.NewValue is not true) return;
        box.AllowDrop = true;
        // TextBox tự xử lý kéo-thả chữ nên phải chặn ở Preview để nhận file.
        box.PreviewDragOver += (_, args) =>
        {
            args.Effects = args.Data.GetDataPresent(DataFormats.FileDrop) ? DragDropEffects.Copy : DragDropEffects.None;
            args.Handled = true;
        };
        box.PreviewDrop += (_, args) =>
        {
            if (Paths(args) is not { } dropped || Accepted(box, dropped) is not [var first, ..] paths) return;
            box.SetCurrentValue(TextBox.TextProperty, GetMultiple(box) ? string.Join(FormModel.PathSeparator, paths) : first);
            box.GetBindingExpression(TextBox.TextProperty)?.UpdateSource();
            args.Handled = true;
        };
    }
}
