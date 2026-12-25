using System.IO;
using System.Windows.Media.Imaging;
using SuperMOOO.Workflows.Whiteboard;

namespace SuperMOOO.App.Features.S18;

/// <summary>Một dòng ở tab "Sửa cảnh": ảnh thu nhỏ, lời đọc và prompt ảnh sửa được, thời lượng, trạng thái khoá / chờ dựng lại.</summary>
public sealed partial class RepairSceneItem : ObservableObject
{
    public RepairSceneItem(RepairSceneInfo info)
    {
        Index = info.Index;
        AudioPath = info.AudioPath;
        Duration = info.Duration;
        Narration = info.Narration;
        ImagePrompt = info.ImagePrompt;
        Locked = info.Locked;
        Pending = info.Pending;
        Thumbnail = Load(info.ImagePath);
    }

    public int Index { get; }
    public string AudioPath { get; }
    public double Duration { get; }
    public BitmapImage? Thumbnail { get; }
    public string Title => $"Cảnh {Index} · {Duration:0.0} giây";
    public string Status => Pending ? "Đã đổi, chờ dựng lại" : "Đã dựng";
    public bool CanEdit => !Locked;

    [ObservableProperty] public partial string Narration { get; set; }
    [ObservableProperty] public partial string ImagePrompt { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(CanEdit))]
    public partial bool Locked { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(Status))]
    public partial bool Pending { get; set; }

    private static BitmapImage? Load(string path)
    {
        if (!File.Exists(path)) return null;
        try
        {
            var bitmap = new BitmapImage();
            bitmap.BeginInit();
            bitmap.CacheOption = BitmapCacheOption.OnLoad;
            bitmap.UriSource = new Uri(path);
            bitmap.DecodePixelWidth = 240;
            bitmap.EndInit();
            bitmap.Freeze();
            return bitmap;
        }
        catch (Exception e) when (e is IOException or NotSupportedException or InvalidOperationException)
        {
            return null;
        }
    }
}
