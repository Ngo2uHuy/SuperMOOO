namespace SuperMOOO.Core.Models;

public static class ExportQualities
{
    public const string Draft = "draft", Standard = "standard", High = "high", UltraHd = "4k";
    public static readonly string[] All = [Draft, Standard, High, UltraHd];
}

/// <summary>Cách đưa nguồn vào khung khi tỉ lệ khác nhau: nền mờ (nguồn vừa khung trên nền chính nó phóng to làm mờ), cắt giữa, viền đen.</summary>
public static class ExportFits
{
    public const string Blur = "blur", Crop = "crop", Pad = "pad";
    public static readonly string[] All = [Blur, Crop, Pad];
}

/// <summary>Lựa chọn "Xuất cho" lưu trong options của job; Target "original" = giữ hành vi riêng của từng màn như trước.</summary>
public sealed record ExportSettings(string Target = ExportTargets.OriginalId, string Quality = ExportQualities.Standard, string Fit = ExportFits.Blur)
{
    public bool IsOriginal => !ExportTargets.Find(Target).IsPreset;
}

/// <param name="AudioKbps">AAC theo mức Nháp / Chuẩn / Cao (4K dùng mức Cao).</param>
/// <param name="HighFactor">Hệ số bitrate mức Cao so với Chuẩn.</param>
/// <param name="MaxSeconds">Quá thời lượng này thì cảnh báo (không chặn).</param>
/// <param name="MaxMegabytes">Quá dung lượng này thì cảnh báo (không chặn).</param>
public sealed record ExportTarget(string Id, string Platform, string Name, string Aspect, int[] AudioKbps, double HighFactor = 1.25,
    int? MaxSeconds = null, int? MaxMegabytes = null, bool AllowsUltraHd = false)
{
    public bool IsOriginal => Id == ExportTargets.OriginalId;
    /// <summary>Không theo preset nào: các ô tỉ lệ/độ phân giải của màn đã sửa tay (chỉ hiện ở màn có ô riêng, vd. S06).</summary>
    public bool IsCustom => Id == ExportTargets.CustomId;
    public bool IsPreset => !IsOriginal && !IsCustom;
    public string Label => IsPreset ? $"{Platform} · {Name}" : Name;
    public string Group => IsPreset ? Platform : "Chung";
}

/// <summary>
/// Bảng preset nền tảng, một nơi duy nhất. Nguồn (tra 12/2026):
/// YouTube "Recommended upload encoding settings" (support.google.com/youtube/answer/1722171): H.264, AAC-LC 48 kHz, moov ở đầu file,
/// SDR 720p 5/7,5 Mbps, 1080p 8/12, 1440p 16/24, 2160p 35–45/53–68 Mbps (≤30/≤60 fps), stereo tới 384 kbps; Shorts tối đa 3 phút (10/2024).
/// Meta (Reels/feed) khuyên 1080 cạnh ngắn, H.264 + AAC 128 kbps trở lên, 30 fps; Instagram Reels tối đa 3 phút (01/2025).
/// TikTok/Facebook Reels: giới hạn đổi thường xuyên, các số dưới là ước lượng thận trọng.
/// </summary>
public static class ExportTargets
{
    public const string OriginalId = "original";
    public const string CustomId = "custom";

    private static readonly int[] YouTubeAudio = [192, 256, 384];
    private static readonly int[] SocialAudio = [128, 192, 192];

    public static readonly ExportTarget Original = new(OriginalId, "", "Giữ nguyên nguồn (như trước)", "Original", SocialAudio);

    public static IReadOnlyList<ExportTarget> All { get; } =
    [
        Original,
        new("youtube", "YouTube", "Video ngang 16:9", "16:9", YouTubeAudio, 1.5, AllowsUltraHd: true),
        new("youtube_shorts", "YouTube", "Shorts 9:16", "9:16", YouTubeAudio, 1.5, MaxSeconds: 180),
        // Ước lượng: app cho 10 phút; upload web thận trọng ~500 MB.
        new("tiktok", "TikTok", "Video 9:16", "9:16", SocialAudio, MaxSeconds: 600, MaxMegabytes: 500),
        // Ước lượng: Reels Facebook từng giới hạn 90 s; dài hơn có thể đăng thành video thường.
        new("facebook_reels", "Facebook", "Reels 9:16", "9:16", SocialAudio, MaxSeconds: 90),
        new("facebook_feed", "Facebook", "Bài feed dọc 4:5", "4:5", SocialAudio),
        new("facebook_square", "Facebook", "Vuông 1:1", "1:1", SocialAudio),
        new("facebook_landscape", "Facebook", "Video ngang 16:9", "16:9", SocialAudio),
        new("instagram_reels", "Instagram", "Reels 9:16", "9:16", SocialAudio, MaxSeconds: 180),
        new("instagram_feed", "Instagram", "Bài feed dọc 4:5", "4:5", SocialAudio)
    ];

    public static readonly ExportTarget Custom = new(CustomId, "", "Tuỳ chỉnh (theo các ô bên dưới)", "Original", SocialAudio);

    public static ExportTarget Find(string? id) => id == CustomId ? Custom : All.FirstOrDefault(t => t.Id == id) ?? Original;

    /// <summary>Preset của một nền tảng đăng ("TikTok", "YouTube", "Facebook", "Instagram").</summary>
    public static IReadOnlyList<ExportTarget> ForPlatform(string? platform) =>
        [.. All.Where(t => t.IsPreset && t.Platform.Equals(platform?.Trim(), StringComparison.OrdinalIgnoreCase))];

    /// <summary>
    /// Preset khớp với tỉ lệ + cạnh ngắn đang đặt ở màn (vd. S06 sau khi nạp mẫu); ưu tiên giữ preset hiện tại nếu cùng tỉ lệ.
    /// null = không preset nào khớp (cạnh ngắn ngoài 720/1080/2160 hoặc tỉ lệ lạ).
    /// </summary>
    public static ExportSettings? Match(string aspect, int shortSide, string fit, ExportSettings? current)
    {
        current ??= new ExportSettings();
        if (aspect.Trim().Equals("Original", StringComparison.OrdinalIgnoreCase)) return current with { Target = OriginalId, Fit = fit };
        var quality = shortSide switch
        {
            720 => ExportQualities.Draft,
            1080 => current.Quality == ExportQualities.High ? ExportQualities.High : ExportQualities.Standard,
            2160 => ExportQualities.UltraHd,
            _ => null
        };
        if (quality is null) return null;
        var now = Find(current.Target);
        var target = now.IsPreset && now.Aspect == aspect && QualitiesFor(now).Contains(quality) ? now
            : All.FirstOrDefault(t => t.IsPreset && t.Aspect == aspect && QualitiesFor(t).Contains(quality));
        return target is null ? null : new ExportSettings(target.Id, quality, fit);
    }

    /// <summary>
    /// Cảnh báo video không hợp nền tảng đăng: sai khổ, quá thời lượng của khổ đó, cạnh ngắn dưới 720, vượt dung lượng ước lượng.
    /// Chỉ để cảnh báo; không re-encode, không chặn đăng.
    /// </summary>
    public static IReadOnlyList<string> MismatchWarnings(string? platform, int width, int height, double? seconds, long? bytes)
    {
        var targets = ForPlatform(platform);
        if (targets.Count == 0 || width <= 0 || height <= 0) return [];
        var ratio = (double)width / height;
        var fitting = targets.Where(t => Math.Abs(Ratio(t.Aspect) - ratio) < 0.03).ToList();
        var list = new List<string>();
        if (fitting.Count == 0)
            list.Add($"Video {width}×{height} không đúng khổ {targets[0].Platform} (nên {string.Join(" hoặc ", targets.Select(t => t.Aspect).Distinct())}).");
        else if (fitting.All(t => t.MaxSeconds is { } max && seconds > max))
            list.AddRange(LimitWarnings(fitting.MaxBy(t => t.MaxSeconds)!, seconds, null));
        if (Math.Min(width, height) < 720) list.Add($"Video {width}×{height} dưới 720p, {targets[0].Platform} sẽ hiển thị kém nét.");
        if (targets.FirstOrDefault(t => t.MaxMegabytes is not null) is { } sized) list.AddRange(LimitWarnings(sized, null, bytes));
        return list;
    }

    private static double Ratio(string aspect) =>
        aspect.Split(':') is [var w, var h] && double.TryParse(w, System.Globalization.CultureInfo.InvariantCulture, out var a) && double.TryParse(h, System.Globalization.CultureInfo.InvariantCulture, out var b) && b > 0 ? a / b : 0;

    /// <summary>Lựa chọn tỉ lệ cũ đã lưu → preset tương ứng để người dùng không bị reset.</summary>
    public static ExportSettings FromLegacyAspect(string? aspect) => new((aspect ?? "").Trim() switch
    {
        "9:16" => "tiktok",
        "16:9" => "youtube",
        "1:1" => "facebook_square",
        "4:5" => "facebook_feed",
        _ => OriginalId
    });

    /// <summary>Mức chất lượng dùng được với preset (4K chỉ cho YouTube ngang).</summary>
    public static IReadOnlyList<string> QualitiesFor(ExportTarget target) =>
        target.AllowsUltraHd ? ExportQualities.All : [ExportQualities.Draft, ExportQualities.Standard, ExportQualities.High];

    public static string QualityLabel(string quality) => quality switch
    {
        ExportQualities.Draft => "Nháp (720p, nhanh)",
        ExportQualities.High => "Cao (1080p, bitrate cao)",
        ExportQualities.UltraHd => "4K (3840×2160)",
        _ => "Chuẩn (1080p)"
    };

    public static string FitLabel(string fit) => fit switch
    {
        ExportFits.Crop => "Cắt giữa (lấp đầy khung)",
        ExportFits.Pad => "Viền đen",
        _ => "Nền mờ"
    };

    /// <summary>Bitrate video khuyến nghị (kbps) theo cạnh ngắn và fps, quy đổi theo số điểm ảnh so với khung 16:9 cùng cạnh ngắn.</summary>
    public static int VideoKbps(int width, int height, int fps)
    {
        var shortSide = Math.Min(width, height);
        var high = fps > 30;
        var (rowKbps, rowShort) = shortSide switch
        {
            <= 720 => (high ? 7500 : 5000, 720),
            <= 1080 => (high ? 12000 : 8000, 1080),
            <= 1440 => (high ? 24000 : 16000, 1440),
            _ => (high ? 60000 : 40000, 2160)
        };
        var pixels = (double)width * height / (rowShort * rowShort * 16 / 9.0);
        return Math.Max(1000, (int)Math.Round(rowKbps * Math.Min(1, pixels) / 500) * 500);
    }

    /// <summary>Cảnh báo giới hạn của nền tảng; không chặn xuất.</summary>
    public static IReadOnlyList<string> LimitWarnings(ExportTarget target, double? seconds, long? bytes)
    {
        var list = new List<string>();
        if (target.MaxSeconds is { } max && seconds > max)
            list.Add($"{target.Label} giới hạn {FormatSeconds(max)}, video dài {FormatSeconds((int)Math.Round(seconds.Value))}.");
        if (target.MaxMegabytes is { } mb && bytes > mb * 1024L * 1024)
            list.Add($"{target.Label}: file {bytes.Value / 1024 / 1024} MB, vượt ~{mb} MB khi tải lên qua web.");
        return list;
    }

    public static string LimitNote(ExportTarget target)
    {
        var parts = new List<string>();
        if (target.MaxSeconds is { } s) parts.Add("tối đa " + FormatSeconds(s));
        if (target.MaxMegabytes is { } mb) parts.Add($"~{mb} MB khi tải qua web");
        return parts.Count == 0 ? "" : "Giới hạn: " + string.Join(", ", parts) + ".";
    }

    private static string FormatSeconds(int s) => s % 60 == 0 ? $"{s / 60} phút" : s < 60 ? $"{s} giây" : $"{s / 60} phút {s % 60} giây";
}
