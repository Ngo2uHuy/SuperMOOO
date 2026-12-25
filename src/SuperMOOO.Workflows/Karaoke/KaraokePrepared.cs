namespace SuperMOOO.Workflows.Karaoke;

/// <summary>Mã nguồn chữ của lời karaoke, theo thứ tự ưu tiên.</summary>
public static class LyricsSources
{
    public const string Pasted = "pasted", LrcLib = "lrclib", Subtitle = "subtitle", Description = "description", Asr = "asr";

    /// <summary>Nguồn không phải chữ AI nghe: được dựng luôn không cần duyệt.</summary>
    public static bool IsStandard(string? source) => source is Pasted or LrcLib or Subtitle or Description;
}

/// <param name="Doubtful">Từ Whisper nghe kém chắc (xác suất &lt; 0,5), chỉ có khi chữ là của ASR.</param>
/// <param name="Corrected">Từ AI đã sửa chính tả, dạng "cũ → mới".</param>
public sealed record KaraokePreparedLine(double Start, double End, string Text, IReadOnlyList<string> Doubtful, IReadOnlyList<string>? Corrected = null);

/// <summary>
/// Kết quả pha "Chuẩn bị lời" của S27 (cache\jobs\&lt;id&gt;\karaoke_prepared.json): giữ transcript để pha "Dựng video" khớp lại lời đã sửa
/// mà không phải tách giọng hay nhận diện lại.
/// </summary>
public sealed class KaraokePrepared
{
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web) { WriteIndented = false };

    /// <summary>File bài hát cục bộ (link thì là file đã tải).</summary>
    public string Source { get; set; } = "";
    public string? Title { get; set; }
    public string Language { get; set; } = "";
    public string LyricsSource { get; set; } = LyricsSources.Asr;
    public string SourceNote { get; set; } = "";
    public List<string> Warnings { get; set; } = [];
    /// <summary>Lời đã dùng để khớp (trước khi người dùng sửa) và mốc đầu dòng LRC tương ứng (null nếu không có).</summary>
    public List<string> Lyrics { get; set; } = [];
    public List<double>? LineStarts { get; set; }
    public List<KaraokePreparedLine> Lines { get; set; } = [];
    public Transcript? Transcript { get; set; }

    public bool NeedsReview => !LyricsSources.IsStandard(LyricsSource);

    public static async Task<KaraokePrepared> LoadAsync(string path, CancellationToken ct = default)
    {
        if (!File.Exists(path)) throw new FileNotFoundException("Không còn dữ liệu chuẩn bị lời (cache đã dọn). Bấm \"Chuẩn bị lời\" lại.", path);
        await using var stream = File.OpenRead(path);
        return await JsonSerializer.DeserializeAsync<KaraokePrepared>(stream, Json, ct)
               ?? throw new InvalidDataException("File chuẩn bị lời hỏng. Bấm \"Chuẩn bị lời\" lại.");
    }

    public async Task SaveAsync(string path, CancellationToken ct = default)
    {
        await using var stream = File.Create(path);
        await JsonSerializer.SerializeAsync(stream, this, Json, ct);
    }
}
