using System.Globalization;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Data;
using System.Windows.Media.Imaging;
using SuperMOOO.Publishing.Library;

namespace SuperMOOO.App.Features.S14;

public partial class ComposeView : UserControl
{
    public ComposeView() => InitializeComponent();

    private void MediaDragOver(object sender, DragEventArgs e)
    {
        e.Effects = e.Data.GetDataPresent(DataFormats.FileDrop) ? DragDropEffects.Copy : DragDropEffects.None;
        e.Handled = true;
    }

    private async void MediaDrop(object sender, DragEventArgs e)
    {
        if (DataContext is not ComposeViewModel vm || vm.IsBusy || e.Data.GetData(DataFormats.FileDrop) is not string[] paths) return;
        var images = paths.Where(MediaFiles.IsImage).ToArray();
        if (images.Length > 0) await vm.ImportImagesAsync(images);
        var videos = paths.Where(MediaFiles.IsVideo).ToArray();
        if (videos.Length > 0) await vm.ImportVideosAsync(videos);
        e.Handled = true;
    }
}

/// <summary>Gắn đường dẫn ảnh vào Image: File.Exists + giải mã chạy nền (IsAsync của Binding chỉ đưa getter ra nền, converter vẫn chạy trên UI), bitmap nhỏ nên ảnh nhiều MP không bị nạp nguyên kích thước.</summary>
public static class ThumbnailImage
{
    public static readonly DependencyProperty PathProperty =
        DependencyProperty.RegisterAttached("Path", typeof(string), typeof(ThumbnailImage), new PropertyMetadata(null, OnPathChanged));

    public static string? GetPath(DependencyObject d) => (string?)d.GetValue(PathProperty);
    public static void SetPath(DependencyObject d, string? value) => d.SetValue(PathProperty, value);

    private static async void OnPathChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is not Image image) return;
        image.Source = null;
        if (e.NewValue is not string { Length: > 0 } path) return;
        var bitmap = await Task.Run(() => Load(path));
        // Dòng được tái dùng (ảo hoá) có thể đã đổi sang ảnh khác trong lúc nạp.
        if (GetPath(image) == path) image.Source = bitmap;
    }

    private static BitmapImage? Load(string path)
    {
        if (!File.Exists(path)) return null;
        try
        {
            var bitmap = new BitmapImage();
            bitmap.BeginInit();
            bitmap.DecodePixelWidth = 280;
            bitmap.CacheOption = BitmapCacheOption.OnLoad;
            bitmap.UriSource = new Uri(path);
            bitmap.EndInit();
            bitmap.Freeze();
            return bitmap;
        }
        catch (Exception e) when (e is IOException or NotSupportedException or InvalidOperationException or UnauthorizedAccessException) { return null; }
    }
}
