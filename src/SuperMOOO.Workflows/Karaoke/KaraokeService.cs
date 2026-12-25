using SuperMOOO.AI.Catalog;
using SuperMOOO.Workflows.Projects;
using SuperMOOO.Workflows.Steps;
using SuperMOOO.Workflows.Auto;

namespace SuperMOOO.Workflows.Karaoke;

public static class KaraokeBackground
{
    public const string Source = "source", Video = "video", Image = "image", Color = "color";
}

public sealed record KaraokeLanguage(string Code, string Name)
{
    public string Display => Code == "auto" ? Name : $"{Name} ({Code})";
}

/// <summary>Lựa chọn của S27. VocalVolume là hệ số tuyến tính 0–0,3 của track giọng trộn lại vào nền.</summary>
public sealed class KaraokeOptions
{
    public string Language { get; set; } = "auto";
    /// <summary>Lời bài hát, mỗi dòng một câu; trống thì dùng chữ ASR.</summary>
    public string Lyrics { get; set; } = "";
    public string SeparationQuality { get; set; } = Core.Models.SeparationQuality.Default;
    public double VocalVolume { get; set; }
    public string Background { get; set; } = KaraokeBackground.Source;
    public string? BackgroundPath { get; set; }
    public string BackgroundColor { get; set; } = "#101828";
    public bool Zoom { get; set; } = true;
    public string TextColor { get; set; } = "#FFFFFF";
    public string SungColor { get; set; } = "#FF6600";
    /// <summary>Null = tự chọn theo ngôn ngữ (<see cref="KaraokeService.DefaultFont"/>).</summary>
    public string? FontName { get; set; }
    /// <summary>Hiện tên bài vài giây đầu: Title, trống thì lấy tiêu đề video tải từ link.</summary>
    public bool ShowTitle { get; set; }
    public string? Title { get; set; }
    /// <summary>Đổi tone nhạc nền -6..+6 bán cung.</summary>
    public int PitchSemitones { get; set; }
    /// <summary>Tốc độ bài 80–120 %; mốc lời tự co giãn theo.</summary>
    public int TempoPercent { get; set; } = 100;
    public ExportSettings? Export { get; set; }
    public string? OutputFolder { get; set; }
    /// <summary>Không dán lời thì tra LRCLIB (chỉ gửi tên bài, nghệ sĩ, thời lượng).</summary>
    public bool OnlineLyrics { get; set; } = true;
    /// <summary>Chữ do AI nghe thì nhờ LLM sửa chính tả (giữ số dòng/số từ).</summary>
    public bool AiSpellFix { get; set; }
    public string? LlmProvider { get; set; }
    public string? LlmModel { get; set; }
    /// <summary>Chỉnh lệch lời -1..+1 s (dương = chữ chạy trễ hơn).</summary>
    public double LyricsOffset { get; set; }
}

/// <summary>S27: một bài (video/audio) → tách giọng → nhận diện lời trên giọng → khớp lời → video karaoke + nhạc không lời + .ass/.lrc.</summary>
[Service]
public sealed class KaraokeService(IJobQueue jobs, ProjectIndex projects)
{
    public const int MaxLyricsChars = 20000;

    public static readonly IReadOnlySet<string> AudioExtensions =
        new HashSet<string>(StringComparer.OrdinalIgnoreCase) { ".mp3", ".wav", ".flac", ".m4a", ".aac", ".ogg", ".opus", ".wma" };

    public static readonly IReadOnlySet<string> MediaExtensions =
        new HashSet<string>(AudioExtensions.Concat([".mp4", ".mkv", ".mov", ".avi", ".webm", ".flv", ".ts"]), StringComparer.OrdinalIgnoreCase);

    private static readonly KaraokeLanguage[] Preferred =
    [
        new("auto", "Tự nhận diện"), new("vi", "Tiếng Việt"), new("en", "Tiếng Anh"), new("ko", "Tiếng Hàn · Hàn Quốc"),
        new("ja", "Tiếng Nhật · Nhật Bản"), new("zh-CN", "Tiếng Trung · giản thể"), new("zh-TW", "Tiếng Trung · phồn thể (Đài Loan)"),
        new("yue", "Tiếng Quảng Đông"), new("th", "Tiếng Thái · Thái Lan"), new("km", "Tiếng Khmer · Campuchia"), new("lo", "Tiếng Lào"),
        new("my", "Tiếng Miến Điện · Myanmar")
    ];

    /// <summary>Ngôn ngữ ưu tiên của karaoke rồi các ngôn ngữ còn lại của app (mỗi mã chính một mục; Whisper đọc được cả).</summary>
    public static IReadOnlyList<KaraokeLanguage> Languages { get; } =
    [
        .. Preferred,
        .. LanguageCatalog.All.Select(l => (Primary: LyricAligner.Primary(l.Code), l.Name))
            .Where(l => Preferred.All(p => LyricAligner.Primary(p.Code) != l.Primary))
            .DistinctBy(l => l.Primary).Select(l => new KaraokeLanguage(l.Primary, l.Name.Split(" · ")[0]))
    ];

    /// <summary>Font Windows có sẵn đủ chữ cho ngôn ngữ; libass tự tìm font hệ thống theo tên.</summary>
    public static string DefaultFont(string language) => LyricAligner.Primary(language) switch
    {
        "th" or "lo" => "Leelawadee UI",
        "km" => HasFont("KhmerUI.ttf") ? "Khmer UI" : HasFont("daunpenh.ttf") ? "DaunPenh" : "Leelawadee UI",
        "my" => "Myanmar Text",
        "ko" => "Malgun Gothic",
        "ja" => "Yu Gothic UI",
        "zh" => language.Equals("zh-TW", StringComparison.OrdinalIgnoreCase) ? "Microsoft JhengHei" : "Microsoft YaHei",
        "yue" => "Microsoft JhengHei",
        _ => "Arial"
    };

    private static bool HasFont(string file) => File.Exists(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Fonts), file));

    public static IReadOnlyList<string> SplitLyrics(string? text) =>
        (text ?? "").Replace("\r\n", "\n").Split('\n').Select(l => l.Trim()).Where(l => l.Length > 0).ToList();

    /// <summary>Một lượt: chuẩn bị lời rồi dựng luôn (không duyệt).</summary>
    public Task<string> StartAsync(string source, KaraokeOptions o, CancellationToken ct = default) => EnqueueAsync("karaoke", source, o, null, ct);

    /// <summary>Pha 1 của S27: tải, tách giọng, nhận diện và tìm lời; kết quả state "karaokePrepared" để duyệt.</summary>
    public Task<string> PrepareAsync(string source, KaraokeOptions o, CancellationToken ct = default) => EnqueueAsync("karaoke_prepare", source, o, null, ct);

    /// <summary>Pha 2: khớp lại lời đã duyệt (<paramref name="lyrics"/>) với transcript đã lưu rồi dựng; tách giọng lấy từ cache.</summary>
    public async Task<string> BuildAsync(string prepared, string lyrics, KaraokeOptions o, CancellationToken ct = default)
    {
        var p = await KaraokePrepared.LoadAsync(prepared, ct);
        if (!File.Exists(p.Source)) throw new FileNotFoundException("Không còn file bài hát đã chuẩn bị. Bấm \"Chuẩn bị lời\" lại.", p.Source);
        if (lyrics.Length > MaxLyricsChars) throw new ArgumentException($"Lời bài hát tối đa {MaxLyricsChars:N0} ký tự.");
        return await EnqueueAsync("karaoke_build", p.Source, o, new KaraokeAlignOptions { Prepared = prepared, Lyrics = lyrics }, ct);
    }

    private async Task<string> EnqueueAsync(string pipeline, string source, KaraokeOptions o, KaraokeAlignOptions? align, CancellationToken ct)
    {
        var isUrl = SourceKinds.IsUrl(source);
        if (!isUrl && !File.Exists(source)) throw new FileNotFoundException("Không tìm thấy file bài hát.", source);
        if (!isUrl && !MediaExtensions.Contains(Path.GetExtension(source)))
            throw new ArgumentException("Chỉ nhận file video, âm thanh (mp4, mkv, mov, mp3, wav, flac, m4a…) hoặc link video.");
        if (o.Lyrics.Length > MaxLyricsChars) throw new ArgumentException($"Lời bài hát tối đa {MaxLyricsChars:N0} ký tự.");
        if (o.VocalVolume is < 0 or > 0.3) throw new ArgumentException("Giữ giọng gốc từ 0 đến 30%.");
        if (o.PitchSemitones is < -6 or > 6) throw new ArgumentException("Đổi tone từ -6 đến +6 bán cung.");
        if (o.TempoPercent is < 80 or > 120) throw new ArgumentException("Tốc độ từ 80 đến 120%.");
        if (o.LyricsOffset is < -1 or > 1) throw new ArgumentException("Chỉnh lệch lời từ -1 đến +1 giây.");
        if (Languages.All(l => l.Code != o.Language)) throw new ArgumentException("Chọn ngôn ngữ lời trong danh sách.");
        switch (o.Background)
        {
            case KaraokeBackground.Video or KaraokeBackground.Image when string.IsNullOrWhiteSpace(o.BackgroundPath) || !File.Exists(o.BackgroundPath):
                throw new FileNotFoundException(o.Background == KaraokeBackground.Video ? "Chưa chọn video nền." : "Chưa chọn ảnh nền.", o.BackgroundPath);
            case KaraokeBackground.Source or KaraokeBackground.Video or KaraokeBackground.Image or KaraokeBackground.Color:
                break;
            default:
                throw new ArgumentException("Kiểu nền không hợp lệ.");
        }

        var folder = o.OutputFolder is { Length: > 0 } f ? f : Path.Combine(projects.OutputRoot(), "Karaoke");
        var name = SourceKinds.NameOf(source);
        var input = new JsonObject
        {
            ["source"] = source,
            ["outputDir"] = folder,
            ["stepOptions"] = new JsonObject
            {
                ["separate"] = PipelineResult.Node(new SeparateVocalsOptions { Quality = o.SeparationQuality, KeepVocals = true, Required = true }),
                ["lyrics"] = PipelineResult.Node(new KaraokeLyricsOptions { Language = o.Language, Lyrics = o.Lyrics, OnlineLyrics = o.OnlineLyrics,
                    AiSpellFix = o.AiSpellFix, LlmProvider = o.LlmProvider, LlmModel = o.LlmModel }),
                ["align"] = align is null ? null : PipelineResult.Node(align),
                ["render"] = PipelineResult.Node(new KaraokeRenderOptions
                {
                    Background = o.Background, BackgroundPath = o.BackgroundPath, BackgroundColor = o.BackgroundColor, Zoom = o.Zoom,
                    VocalVolume = o.VocalVolume, TextColor = o.TextColor, SungColor = o.SungColor,
                    FontName = string.IsNullOrWhiteSpace(o.FontName) ? null : o.FontName.Trim(), Title = string.IsNullOrWhiteSpace(o.Title) ? null : o.Title.Trim(),
                    ShowTitle = o.ShowTitle, PitchSemitones = o.PitchSemitones, TempoPercent = o.TempoPercent, Export = o.Export,
                    LyricsOffset = o.LyricsOffset
                })
            }
        };
        // Link: tên file kết quả lấy theo file yt-dlp tải về (tên video) thay vì mã url_xxxx.
        if (!isUrl) input["name"] = name;
        SourceKinds.MarkDownload(input);
        var label = pipeline switch { "karaoke_prepare" => "Karaoke (chuẩn bị lời)", "karaoke_build" => "Karaoke (dựng)", _ => "Karaoke" };
        return await jobs.EnqueueAsync(new JobRequest(JobTypes.Pipeline, $"{label}: {name}", PipelineResult.Pipeline(pipeline, input), JobLane.Media), ct);
    }
}
