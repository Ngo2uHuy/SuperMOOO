using System.Security.Cryptography;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;
using SuperMOOO.Media.Ffmpeg;

namespace SuperMOOO.Media.Quality;

/// <summary>Mức của một mục kiểm tra; lưu nguyên chữ trong .qa.json để màn khác hiển thị thẳng.</summary>
public static class QaLevel
{
    public const string Error = "Lỗi", Warning = "Cảnh báo", Ok = "OK";
}

/// <param name="At">Mốc bắt đầu (giây) nếu lỗi nằm ở một đoạn của video.</param>
public sealed record QaItem(string Level, string Message, double? At = null, double? End = null)
{
    /// <summary>Dòng cảnh báo cho state "warnings" của job.</summary>
    public string Line => $"Kiểm tra thành phẩm – {Level}: {Message}";
}

/// <param name="Size">Dung lượng file lúc kiểm tra: file bị ghi lại sau đó thì báo cáo không còn đúng.</param>
/// <param name="SpeechErrorRate">Tỉ lệ sai từ (hoặc ký tự với zh/ja) giữa lời kỳ vọng và lời ASR nghe được; null nếu không so lời.</param>
public sealed record QaReport(string Video, long Size, DateTimeOffset CheckedAt, double Duration, double CheckSeconds, double? Lufs, double? TruePeak,
    double? SpeechErrorRate, IReadOnlyList<QaItem> Items, IReadOnlyList<string> Frames)
{
    [JsonIgnore] public bool HasErrors => Items.Any(i => i.Level == QaLevel.Error);
    [JsonIgnore] public IEnumerable<QaItem> Problems => Items.Where(i => i.Level != QaLevel.Ok);
}

/// <param name="ExpectedSeconds">Thời lượng phải khớp (± max(3 %, 1 s)); null = không biết.</param>
/// <param name="MinSeconds">Thời lượng tối thiểu (vd. độ dài giọng đọc): ngắn hơn là lời bị cắt.</param>
/// <param name="AllowStill">Video vốn là ảnh tĩnh/slide/sách nói/nhạc: không cảnh báo hình đứng yên.</param>
public sealed record QaOptions(double? ExpectedSeconds = null, double? MinSeconds = null, ExportSettings? Export = null, bool AllowStill = false,
    double TargetLufs = -14);

/// <summary>
/// Kiểm tra thành phẩm sau khi dựng chỉ bằng ffmpeg/ffprobe: một lượt giải mã gộp blackdetect + freezedetect (hình thu nhỏ 320 px, 10 fps cho nhẹ)
/// và silencedetect + ebur128 (LUFS tích hợp, true peak), thêm ffprobe (codec, kích thước, độ dài từng luồng) và 5 khung ảnh nhỏ.
/// Ngưỡng chọn để không báo nhầm: chuyển cảnh qua đen ~0,5–1 s, fade đầu/cuối ≤ 2 s, ngắt giữa câu &lt; 3 s đều không bị báo.
/// </summary>
[Service]
public sealed partial class OutputQualityChecker(FfmpegRunner ffmpeg, IMediaProbe probe, IProcessRunner runner, IToolLocator tools, AppPaths paths)
{
    private const double Edge = 0.5;            // bỏ qua 0,5 s đầu/cuối (khung đen/lặng lúc mở/đóng)
    private const double BlackMin = 1.0;
    private const double EdgeFadeMax = 2.0;     // đen chạm đầu/cuối dài hơn mức fade thông thường mới báo
    private const double FreezeMin = 3.0;
    private const double StillRatio = 0.6;      // ≥ 60 % thời lượng đứng hình: video ảnh tĩnh/slide, không báo từng đoạn
    private const double SilenceMin = 3.0;
    private const double MaxTruePeak = -1.0;
    private static readonly CultureInfo Vi = CultureInfo.GetCultureInfo("vi-VN");
    private static readonly string[] VideoExtensions = [".mp4", ".mov", ".mkv", ".webm", ".avi", ".m4v"];

    public static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping
    };

    /// <summary>File báo cáo cạnh thành phẩm: "&lt;tên&gt;.qa.json".</summary>
    public static string ReportPath(string video) => Path.ChangeExtension(video, ".qa.json");

    public static async Task SaveAsync(QaReport report, CancellationToken ct)
    {
        var path = ReportPath(report.Video);
        var temp = path + ".tmp";
        await File.WriteAllTextAsync(temp, JsonSerializer.Serialize(report, Json), ct);
        File.Move(temp, path, overwrite: true);
    }

    /// <summary>Báo cáo đã lưu của video; null nếu chưa kiểm tra, file hỏng hoặc video đã bị ghi lại sau lần kiểm tra.</summary>
    public static async Task<QaReport?> ReadAsync(string video, CancellationToken ct)
    {
        var path = ReportPath(video);
        if (!File.Exists(path) || !File.Exists(video)) return null;
        try
        {
            var report = JsonSerializer.Deserialize<QaReport>(await File.ReadAllTextAsync(path, ct), Json);
            return report is not null && report.Size == new FileInfo(video).Length ? report : null;
        }
        catch (Exception e) when (e is JsonException or IOException) { return null; }
    }

    public async Task<QaReport> CheckAsync(string video, QaOptions o, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var started = DateTimeOffset.UtcNow;
        var items = new List<QaItem>();
        var full = Path.GetFullPath(video);
        var size = File.Exists(full) ? new FileInfo(full).Length : 0;
        MediaInfo info;
        try { info = await probe.ProbeAsync(full, ct); }
        catch (MediaProbeException e)
        {
            items.Add(new(QaLevel.Error, "Không đọc được file: " + e.Message));
            return new QaReport(full, size, started, 0, Elapsed(started), null, null, null, items, []);
        }

        var duration = info.Duration.TotalSeconds;
        var streams = await StreamsAsync(full, ct);
        CheckFormat(info, streams, o, items, full);
        if (duration <= 0.5)
        {
            items.Add(new(QaLevel.Error, $"Video quá ngắn ({S(duration)} s)."));
            return new QaReport(full, size, started, duration, Elapsed(started), null, null, null, items, []);
        }

        var analysis = await AnalyzeAsync(full, info, duration, progress, ct);
        CheckDecode(analysis, duration, items);
        if (info.Video is not null)
        {
            var black = CheckBlack(analysis.Black, duration, items);
            if (!o.AllowStill) CheckFreeze(analysis.Freeze, black, duration, items);
        }
        if (info.Audio is not null)
        {
            var silent = CheckSilence(analysis.Silence, duration, items);
            if (!silent) CheckLoudness(analysis.Lufs, analysis.TruePeak, o.TargetLufs, items);
        }

        // Khung cuối lấy trong phần hình giải mã được (luồng hình ngắn hơn tiếng hoặc file cắt cụt thì tua quá cuối không ra khung).
        var frames = info.Video is null ? [] : await FramesAsync(full, Math.Min(streams.VideoSeconds ?? duration, duration * analysis.Decoded), items, ct);
        if (!items.Any(i => i.Level != QaLevel.Ok)) items.Add(new(QaLevel.Ok, "Không phát hiện lỗi hình/tiếng."));
        return new QaReport(full, size, started, duration, Elapsed(started), analysis.Lufs, analysis.TruePeak, null, items, frames);
    }

    private sealed record StreamFacts(string? PixelFormat, double? VideoSeconds, double? AudioSeconds);

    private sealed record Analysis(List<(double Start, double End)> Black, List<(double Start, double End)> Freeze, List<(double Start, double End)> Silence,
        double? Lufs, double? TruePeak, int DecodeErrors, double Decoded, string? Failure);

    private static void CheckFormat(MediaInfo info, StreamFacts streams, QaOptions o, List<QaItem> items, string path)
    {
        var isVideoFile = VideoExtensions.Contains(Path.GetExtension(path), StringComparer.OrdinalIgnoreCase);
        if (info.Video is null && isVideoFile) items.Add(new(QaLevel.Error, "File không có luồng hình."));
        if (info.Audio is null) items.Add(new(QaLevel.Error, "File không có tiếng."));

        if (info.Video is { } v)
        {
            if (v.Codec is not ("h264" or "hevc" or "vp9" or "av1"))
                items.Add(new(QaLevel.Warning, $"Codec hình \"{v.Codec}\" có thể không được nền tảng nhận; nên xuất H.264."));
            if (v.Codec is "h264" or "hevc" && streams.PixelFormat is { } pix && pix is not ("yuv420p" or "yuvj420p"))
                items.Add(new(QaLevel.Warning, $"Định dạng điểm ảnh {pix}: nhiều trình phát/nền tảng không phát được (cần yuv420p)."));
            var (w, h) = info.DisplaySize();
            if (ExportPlan.Resolve(o.Export, (w, h), v.Fps) is { } plan && (plan.Width, plan.Height) != (w, h))
                items.Add(new(QaLevel.Warning, $"Kích thước {w}×{h} khác preset \"Xuất cho\" {plan.Target.Label} ({plan.Width}×{plan.Height})."));
            items.Add(new(QaLevel.Ok, $"Hình {w}×{h}, {v.Codec}, {S(v.Fps)} fps" + (info.Audio is { } a ? $"; tiếng {a.Codec} {a.SampleRate} Hz." : ".")));
        }
        if (info.Audio is { } au && au.Codec is not ("aac" or "mp3" or "opus"))
            items.Add(new(QaLevel.Warning, $"Codec tiếng \"{au.Codec}\" có thể không được nền tảng nhận; nên dùng AAC."));

        var duration = info.Duration.TotalSeconds;
        if (o.ExpectedSeconds is { } expected and > 0)
        {
            var diff = duration - expected;
            if (diff < -expected * 0.1) items.Add(new(QaLevel.Error, $"Video ngắn hơn dự kiến {S(-diff)} s ({S(duration)}/{S(expected)} s): có thể bị cắt cụt."));
            else if (Math.Abs(diff) > Math.Max(1, expected * 0.03))
                items.Add(new(QaLevel.Warning, $"Thời lượng {S(duration)} s lệch dự kiến {S(expected)} s ({(diff > 0 ? "+" : "")}{S(diff)} s)."));
        }
        if (o.MinSeconds is { } min && duration < min - 0.5)
            items.Add(new(QaLevel.Warning, $"Video ngắn hơn giọng đọc {S(min - duration)} s: câu cuối có thể bị cắt.", duration));
        if (streams is { VideoSeconds: { } vs, AudioSeconds: { } aus } && Math.Abs(vs - aus) > 1)
            items.Add(new(QaLevel.Warning, vs > aus
                ? $"Tiếng ngắn hơn hình {S(vs - aus)} s: cuối video bị câm."
                : $"Hình ngắn hơn tiếng {S(aus - vs)} s: cuối video đứng hình.", Math.Min(vs, aus)));
    }

    private static void CheckDecode(Analysis a, double duration, List<QaItem> items)
    {
        if (a.Failure is not null) items.Add(new(QaLevel.Error, "File hỏng, ffmpeg không đọc hết: " + a.Failure));
        else if (duration > 5 && a.Decoded < 0.95) items.Add(new(QaLevel.Error, $"Chỉ giải mã được {a.Decoded:P0} thời lượng: file hỏng hoặc bị cắt cụt.", a.Decoded * duration));
        if (a.DecodeErrors > 0)
            items.Add(new(a.DecodeErrors >= 20 ? QaLevel.Error : QaLevel.Warning, $"Có {a.DecodeErrors} lỗi giải mã (khung hình/tiếng có thể bị nhoè, vỡ)."));
    }

    private static List<(double Start, double End)> CheckBlack(List<(double Start, double End)> spans, double duration, List<QaItem> items)
    {
        var total = spans.Sum(s => s.End - s.Start);
        if (total >= duration * 0.5)
        {
            items.Add(new(QaLevel.Error, $"Phần lớn video là màn hình đen ({S(total)}/{S(duration)} s)."));
            return spans;
        }
        AddSpans(items, "Màn hình đen", spans.Where(s =>
            Math.Min(s.End, duration - Edge) - Math.Max(s.Start, Edge) > (s.Start <= Edge || s.End >= duration - Edge ? EdgeFadeMax : BlackMin)));
        return spans;
    }

    private static void CheckFreeze(List<(double Start, double End)> spans, List<(double Start, double End)> black, double duration, List<QaItem> items)
    {
        // Khung đen cũng là khung đứng yên: trừ phần trùng đoạn đen để không báo hai lần.
        var frozen = spans.Select(s => (s.Start, s.End, Seconds: s.End - s.Start - black.Sum(b => Math.Max(0, Math.Min(s.End, b.End) - Math.Max(s.Start, b.Start)))))
            .Where(s => s.Seconds > 0).ToList();
        if (frozen.Sum(s => s.Seconds) >= duration * StillRatio)
        {
            items.Add(new(QaLevel.Ok, "Video chủ yếu là hình tĩnh (ảnh/slide): không xét đoạn đứng hình."));
            return;
        }
        AddSpans(items, "Hình đứng yên", frozen.Where(s => Math.Min(s.End, duration - Edge) - Math.Max(s.Start, Edge) > FreezeMin && s.Seconds > FreezeMin)
            .Select(s => (s.Start, s.End)));
    }

    /// <returns>true nếu gần như cả video câm (bỏ qua kiểm tra âm lượng).</returns>
    private static bool CheckSilence(List<(double Start, double End)> spans, double duration, List<QaItem> items)
    {
        var total = spans.Sum(s => s.End - s.Start);
        if (total >= duration * 0.9)
        {
            items.Add(new(QaLevel.Error, "Gần như không có tiếng (câm cả video)."));
            return true;
        }
        AddSpans(items, "Câm", spans.Where(s => Math.Min(s.End, duration - Edge) - Math.Max(s.Start, Edge) > SilenceMin));
        return false;
    }

    /// <summary>Mỗi loại chỉ liệt kê vài đoạn đầu, còn lại gộp một dòng cho báo cáo gọn.</summary>
    private static void AddSpans(List<QaItem> items, string label, IEnumerable<(double Start, double End)> spans)
    {
        const int shown = 5;
        var list = spans.ToList();
        foreach (var (start, end) in list.Take(shown))
            items.Add(new(QaLevel.Warning, $"{label} {S(end - start)} s ({Clock(start)}–{Clock(end)}).", start, end));
        if (list.Count > shown)
            items.Add(new(QaLevel.Warning, $"… và {list.Count - shown} đoạn \"{label.ToLowerInvariant()}\" khác (tổng {S(list.Skip(shown).Sum(s => s.End - s.Start))} s).",
                list[shown].Start));
    }

    private static void CheckLoudness(double? lufs, double? peak, double target, List<QaItem> items)
    {
        if (lufs is { } i)
        {
            // Nền tảng chỉ hạ video to về −14 chứ không nâng video nhỏ: nhỏ hơn 6 LU là nghe lép hẳn so với video khác.
            if (i < target - 6) items.Add(new(QaLevel.Warning, $"Âm lượng tổng {S(i)} LUFS, nhỏ hơn nhiều mức nền tảng {S(target)} LUFS."));
            else if (i > target + 5) items.Add(new(QaLevel.Warning, $"Âm lượng tổng {S(i)} LUFS, to hơn nhiều mức nền tảng {S(target)} LUFS (sẽ bị hạ, dễ méo)."));
        }
        if (peak > MaxTruePeak) items.Add(new(QaLevel.Warning, $"Đỉnh tiếng {S(peak!.Value)} dBTP vượt {S(MaxTruePeak)} dBTP: dễ vỡ tiếng sau khi nền tảng nén lại."));
        if (lufs is not null || peak is not null)
            items.Add(new(QaLevel.Ok, $"Âm lượng {(lufs is { } l ? S(l) + " LUFS" : "?")}, đỉnh {(peak is { } p ? S(p) + " dBTP" : "?")}."));
    }

    private async Task<Analysis> AnalyzeAsync(string path, MediaInfo info, double duration, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var graph = new List<string>();
        var args = new List<string> { "-i", path };
        if (info.Video is not null) graph.Add("[0:v:0]fps=10,scale=320:-2,blackdetect=d=1:pix_th=0.03,freezedetect=n=-60dB:d=3[v]");
        if (info.Audio is not null) graph.Add("[0:a:0]silencedetect=n=-50dB:d=3,ebur128=peak=true:framelog=verbose[a]");
        args.AddRange(["-filter_complex", string.Join(';', graph)]);
        if (info.Video is not null) args.AddRange(["-map", "[v]"]);
        if (info.Audio is not null) args.AddRange(["-map", "[a]"]);
        args.AddRange(["-f", "null", "-"]);

        var decoded = 0.0;
        var watch = new Watch(p =>
        {
            if (p.Fraction is >= 0 and < 1) decoded = Math.Max(decoded, p.Fraction);
            progress?.Report(p);
        });
        IReadOnlyList<string> log;
        string? failure = null;
        try
        {
            log = (await ffmpeg.RunAsync(new FfmpegJob(args, null, TimeSpan.FromSeconds(duration), Label: "Kiểm tra thành phẩm", LogLevel: "info"), watch, ct)).Log;
        }
        catch (FfmpegException e)
        {
            log = e.Tail;
            failure = e.Tail.LastOrDefault(l => l.Trim().Length > 0)?.Trim() ?? $"mã {e.ExitCode}";
        }
        // Báo cáo tiến độ cuối cùng (0,99) ứng với đã đọc tới cuối; bản ghi ít dòng progress (video ngắn) thì coi như đủ.
        if (decoded >= 0.99 || failure is null && duration < 5) decoded = 1;
        return Parse(log, duration, decoded, failure);
    }

    private static Analysis Parse(IReadOnlyList<string> log, double duration, double decoded, string? failure)
    {
        var black = new List<(double, double)>();
        var freeze = new List<(double, double)>();
        var silence = new List<(double, double)>();
        double? freezeStart = null, silenceStart = null, lufs = null, peak = null;
        var errors = 0;
        foreach (var line in log)
        {
            if (BlackLine().Match(line) is { Success: true } b) black.Add((D(b.Groups[1].Value), D(b.Groups[2].Value)));
            else if (FreezeStart().Match(line) is { Success: true } fs) freezeStart = D(fs.Groups[1].Value);
            else if (FreezeEnd().Match(line) is { Success: true } fe && freezeStart is { } f) { freeze.Add((f, D(fe.Groups[1].Value))); freezeStart = null; }
            else if (SilenceStart().Match(line) is { Success: true } ss) silenceStart = Math.Max(0, D(ss.Groups[1].Value));
            else if (SilenceEnd().Match(line) is { Success: true } se && silenceStart is { } s) { silence.Add((s, D(se.Groups[1].Value))); silenceStart = null; }
            else if (Integrated().Match(line) is { Success: true } i) lufs = Level(i.Groups[1].Value);
            else if (TruePeak().Match(line) is { Success: true } p) peak = Level(p.Groups[1].Value);
            else if (DecodeError().IsMatch(line)) errors++;
        }
        // Đoạn kéo tới hết phần đọc được không có dòng *_end.
        var end = duration * decoded;
        if (freezeStart is { } openFreeze && end > openFreeze) freeze.Add((openFreeze, end));
        if (silenceStart is { } openSilence && end > openSilence) silence.Add((openSilence, end));
        return new Analysis(black, freeze, silence, lufs is > -70 ? lufs : null, peak, errors, decoded, failure);
    }

    private async Task<StreamFacts> StreamsAsync(string path, CancellationToken ct)
    {
        var output = new StringBuilder();
        try
        {
            var result = await runner.RunAsync(new ProcessSpec(tools.Resolve(ToolKind.Ffprobe),
                ["-v", "error", "-show_entries", "stream=codec_type,pix_fmt,duration", "-of", "json", path]), new LineSink(l => { lock (output) output.AppendLine(l); }), ct);
            if (result.ExitCode != 0) return new(null, null, null);
            string text;
            lock (output) text = output.ToString();
            var streams = (JsonNode.Parse(text)?["streams"] as JsonArray ?? []).OfType<JsonObject>().ToList();
            var video = streams.FirstOrDefault(s => (string?)s["codec_type"] == "video");
            var audio = streams.FirstOrDefault(s => (string?)s["codec_type"] == "audio");
            return new((string?)video?["pix_fmt"], Seconds(video), Seconds(audio));
        }
        catch (Exception e) when (e is JsonException or FileNotFoundException) { return new(null, null, null); }

        static double? Seconds(JsonObject? s) => (string?)s?["duration"] is { } d && double.TryParse(d, NumberStyles.Float, CultureInfo.InvariantCulture, out var v) ? v : null;
    }

    /// <summary>
    /// Khung ảnh nhỏ ở đầu, 25/50/75 % và cuối phần hình đọc được, một lệnh ffmpeg (tua bằng -ss trước -i nên nhanh). Lưu ở cache, tên mới mỗi lần
    /// để ảnh WPF đã nạp (cache theo đường dẫn) không hiện khung cũ.
    /// </summary>
    private async Task<IReadOnlyList<string>> FramesAsync(string path, double limit, List<QaItem> items, CancellationToken ct)
    {
        var folder = Path.Combine(paths.CacheDir("quality"), Convert.ToHexString(SHA1.HashData(Encoding.UTF8.GetBytes(path.ToLowerInvariant())))[..16]);
        Directory.CreateDirectory(folder);
        foreach (var old in Directory.EnumerateFiles(folder, "*.jpg"))
            try { File.Delete(old); } catch (IOException) { /* đang hiển thị: lần sau xoá */ }
        var marks = new[] { Math.Min(Edge, limit * 0.02), limit * 0.25, limit * 0.5, limit * 0.75, Math.Max(0, limit - Edge) };
        var stamp = DateTime.UtcNow.Ticks.ToString("x", CultureInfo.InvariantCulture);
        var args = new List<string>();
        foreach (var t in marks) args.AddRange(["-ss", Fmt.N(t, 3), "-i", path]);
        var files = new List<string>();
        for (var k = 0; k < marks.Length; k++)
        {
            var file = Path.Combine(folder, $"frame_{stamp}_{k + 1}.jpg");
            files.Add(file);
            args.AddRange(["-map", $"{k}:v:0", "-frames:v", "1", "-vf", "scale=320:-2", "-q:v", "4", file]);
        }
        try
        {
            await ffmpeg.RunAsync(new FfmpegJob(args, Label: "Chụp khung kiểm tra"), null, ct);
        }
        catch (FfmpegException e) when (!files.Any(File.Exists))
        {
            items.Add(new(QaLevel.Warning, "Không chụp được khung hình: " + e.Tail.LastOrDefault()));
        }
        catch (FfmpegException) { /* thiếu một khung (cuối file hỏng) vẫn hiện các khung còn lại */ }
        return files.Where(File.Exists).ToList();
    }

    private static double Elapsed(DateTimeOffset started) => Math.Round((DateTimeOffset.UtcNow - started).TotalSeconds, 2);

    private static double D(string s) => double.Parse(s, NumberStyles.Float, CultureInfo.InvariantCulture);

    private static double? Level(string s) => s.Contains("inf", StringComparison.OrdinalIgnoreCase) ? null : D(s);

    internal static string S(double v) => Math.Round(v, 1).ToString("0.#", Vi);

    public static string Clock(double seconds)
    {
        var t = TimeSpan.FromSeconds(Math.Max(0, seconds));
        return t.TotalHours >= 1 ? t.ToString(@"h\:mm\:ss", CultureInfo.InvariantCulture) : t.ToString(@"m\:ss", CultureInfo.InvariantCulture);
    }

    [GeneratedRegex(@"black_start:\s*([\d.]+)\s+black_end:\s*([\d.]+)")] private static partial Regex BlackLine();
    [GeneratedRegex(@"freezedetect\.freeze_start:\s*([\d.]+)")] private static partial Regex FreezeStart();
    [GeneratedRegex(@"freezedetect\.freeze_end:\s*([\d.]+)")] private static partial Regex FreezeEnd();
    [GeneratedRegex(@"silence_start:\s*(-?[\d.]+)")] private static partial Regex SilenceStart();
    [GeneratedRegex(@"silence_end:\s*([\d.]+)")] private static partial Regex SilenceEnd();
    [GeneratedRegex(@"^\s*I:\s*(-?[\d.]+|-?inf)\s*LUFS")] private static partial Regex Integrated();
    [GeneratedRegex(@"^\s*Peak:\s*(-?[\d.]+|-?inf)\s*dBFS")] private static partial Regex TruePeak();
    [GeneratedRegex(@"error while decoding|corrupt|concealing|Invalid NAL|decode_slice_header error|missing picture|non-existing PPS|Invalid data found",
        RegexOptions.IgnoreCase)] private static partial Regex DecodeError();

    private sealed class LineSink(Action<string> onLine) : IProgress<string>
    {
        public void Report(string value) => onLine(value);
    }

    // Gọi đồng bộ: Progress<T> đẩy sang SynchronizationContext nên có thể chưa chạy khi ffmpeg đã xong.
    private sealed class Watch(Action<ProgressInfo> onReport) : IProgress<ProgressInfo>
    {
        public void Report(ProgressInfo value) => onReport(value);
    }
}
