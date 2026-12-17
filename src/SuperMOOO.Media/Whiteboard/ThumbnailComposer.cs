using SuperMOOO.Media.Ffmpeg;

namespace SuperMOOO.Media.Whiteboard;

/// <summary>Ảnh bìa từ video do người dùng dựng: lấy một khung hình làm nền rồi để WhiteboardThumbnail phủ chữ in hoa viền đen (dòng đầu vàng).</summary>
[Service]
public sealed class ThumbnailComposer(FfmpegRunner ffmpeg, WhiteboardThumbnail thumbnail)
{
    private const int MaxWords = 6;

    public async Task CreateFromVideoAsync(string videoPath, double atSeconds, string text, int width, int height, string outputPath, CancellationToken ct)
    {
        var frame = Path.Combine(Path.GetTempPath(), "aivs_th_" + Guid.NewGuid().ToString("N") + ".jpg");
        try
        {
            await ffmpeg.RunAsync(new FfmpegJob(["-ss", Fmt.Sec(TimeSpan.FromSeconds(Math.Max(0, atSeconds))), "-i", videoPath, "-frames:v", "1", "-q:v", "2"],
                frame, Label: "Lấy khung ảnh bìa", Light: true), null, ct);
            await thumbnail.CreateAsync(new WhiteboardThumbnailRequest(frame, ShortenText(text), width, height, outputPath), ct);
        }
        finally { try { File.Delete(frame); } catch (IOException) { /* thư mục tạm */ } }
    }

    /// <summary>Chữ bìa ngắn: tối đa 6 từ, bỏ dấu câu cuối để ảnh gọn và dễ đọc ở cỡ nhỏ.</summary>
    public static string ShortenText(string text, int maxWords = MaxWords)
    {
        var words = text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        return string.Join(' ', words.Take(maxWords)).TrimEnd('.', ',', ';', ':', '-', '…', '!', '?', ' ');
    }
}
