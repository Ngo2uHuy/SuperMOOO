using System.IO;
using System.Windows.Media.Imaging;

namespace SuperMOOO.App.Controls;

/// <summary>Nạp ảnh khung hình xem trước ngoài luồng UI; <paramref name="maxWidth"/> chặn giải mã quá độ phân giải khung hiển thị (0 = giữ nguyên, cho màn cần toạ độ pixel gốc).</summary>
public static class FrameImageLoader
{
    public static Task<BitmapSource?> LoadAsync(string path, int maxWidth = 0) => Task.Run(() =>
    {
        try
        {
            if (!File.Exists(path)) return null;
            var shrink = maxWidth > 0 && BitmapFrame.Create(new Uri(path), BitmapCreateOptions.DelayCreation, BitmapCacheOption.None).PixelWidth > maxWidth;
            // OnLoad để không giữ khoá file khung hình.
            var image = new BitmapImage();
            image.BeginInit();
            image.CacheOption = BitmapCacheOption.OnLoad;
            if (shrink) image.DecodePixelWidth = maxWidth;
            image.UriSource = new Uri(path);
            image.EndInit();
            image.Freeze();
            return (BitmapSource?)image;
        }
        catch (Exception e) when (e is IOException or NotSupportedException or InvalidOperationException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
        {
            return null;
        }
    });
}
