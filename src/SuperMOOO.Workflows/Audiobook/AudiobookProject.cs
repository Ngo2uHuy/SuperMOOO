namespace SuperMOOO.Workflows.Audiobook;

public static class AudiobookModes
{
    public const string Keep = "keep", Translate = "translate", Retell = "retell";
}

public static class AudiobookRetellStyles
{
    public const string Summary = "summary", Retell = "retell", KeyPoints = "keypoints";
}

public static class AudiobookBackgrounds
{
    public const string Image = "image", Video = "video", Color = "color";
}

public static class AudiobookVisualizers
{
    public const string None = "none", Waves = "waves", Spectrum = "cqt";
}

/// <summary>Đích chuẩn hoá loudness hai lượt. ACX: RMS -18..-23 dB, đỉnh ≤ -3 dB; -19 LUFS nằm giữa khoảng đó với giọng đọc.</summary>
public static class AudiobookLoudness
{
    public const string YouTube = "youtube", Acx = "acx";
    public static (double Lufs, double TruePeak) Target(string preset) => preset == Acx ? (-19, -3) : (-16, -1.5);
}

public sealed class AudiobookProject
{
    public int Version { get; set; } = 1;
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public string Title { get; set; } = "Sách nói mới";
    public string Author { get; set; } = "";
    public List<AudiobookChapter> Chapters { get; set; } = [];
    public AudiobookOptions Options { get; set; } = new();
    public string? OutputFolder { get; set; }
    public string? OutputVideoPath { get; set; }
    public string? OutputM4bPath { get; set; }
    public string? OutputMp3Path { get; set; }
    public string? ChaptersPath { get; set; }
    public string? SubtitlePath { get; set; }
    public DateTimeOffset UpdatedAt { get; set; } = DateTimeOffset.UtcNow;
}

public sealed class AudiobookChapter
{
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public string Title { get; set; } = "Chương mới";
    /// <summary>File audio/video (lấy tiếng) hoặc .txt/.epub nguồn.</summary>
    public string? SourcePath { get; set; }
    public bool IsText { get; set; }
    /// <summary>Lời gốc: nội dung file văn bản hoặc kết quả ASR.</summary>
    public string SourceText { get; set; } = "";
    /// <summary>Lời sẽ đọc bằng TTS; người dùng sửa được giữa hai pha.</summary>
    public string Text { get; set; } = "";
    /// <summary>Chữ ký cấu hình đã sinh Text; khác cấu hình hiện tại thì pha 1 làm lại chương này.</summary>
    public string? PreparedKey { get; set; }
    public string? ImagePath { get; set; }
    /// <summary>Đoạn của file nguồn (giây) khi một file dài được tách thành nhiều chương; null = cả file.</summary>
    public double? ClipStart { get; set; }
    public double? ClipEnd { get; set; }
    public double DurationSeconds { get; set; }
}

public sealed class AudiobookOptions
{
    public string Mode { get; set; } = AudiobookModes.Keep;
    public string SourceLanguage { get; set; } = "auto";
    public string TargetLanguage { get; set; } = "vi";
    public string TranslationContext { get; set; } = "";
    public string RetellStyle { get; set; } = AudiobookRetellStyles.Summary;
    public string RetellExtra { get; set; } = "";
    public string? LlmProvider { get; set; }
    public string? LlmModel { get; set; }
    public string VoiceId { get; set; } = "";
    public double Speed { get; set; } = 1.0;
    public bool ReuseCache { get; set; } = true;
    /// <summary>Xoá file trung gian trong render\ sau khi xuất xong (mất cache đọc/hình nên chạy lại phải làm từ đầu).</summary>
    public bool AutoCleanTemp { get; set; }
    public bool MergeChapters { get; set; }
    public double ChapterGapSeconds { get; set; } = 1.5;
    public string Loudness { get; set; } = AudiobookLoudness.YouTube;
    /// <summary>Khử nhiễu nhẹ (afftdn) + giảm xì (deesser) cho audio gốc ở chế độ giữ nguyên.</summary>
    public bool CleanVoice { get; set; }
    public string? BgmPath { get; set; }
    public double BgmVolume { get; set; } = 0.12;
    public bool ExportVideo { get; set; } = true;
    public bool ExportM4b { get; set; } = true;
    public bool ExportMp3 { get; set; } = true;
    public bool ExportChapterList { get; set; } = true;
    public bool Subtitles { get; set; }
    public string Background { get; set; } = AudiobookBackgrounds.Image;
    public string? BackgroundPath { get; set; }
    public string BackgroundColor { get; set; } = "#101820";
    public int Height { get; set; } = 1080;
    /// <summary>Preset "Xuất cho"; null = video 16:9 theo Height như trước.</summary>
    public ExportSettings? Export { get; set; }
    public bool ShowChapterTitle { get; set; } = true;
    public double TitleSeconds { get; set; } = 5;
    public string Visualizer { get; set; } = AudiobookVisualizers.None;
}
