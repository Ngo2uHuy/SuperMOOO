using System.ComponentModel.DataAnnotations;
using System.Text;
using SuperMOOO.AI.Asr;
using SuperMOOO.Core.Operations;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Media.Quality;
using SuperMOOO.Media.Subtitles;
using SuperMOOO.Workflows.Creator;
using SuperMOOO.Workflows.Steps;

namespace SuperMOOO.Workflows.Quality;

/// <summary>Một câu lời kỳ vọng (kịch bản/bản dịch đã đọc TTS); Start = mốc trong video nếu biết.</summary>
public sealed record ExpectedSpeech(string Text, double? Start = null);

/// <summary>
/// Kiểm tra thành phẩm (ý tưởng visual QA/reviewer của OpenMontage, tự viết lại): hình/tiếng/định dạng qua <see cref="OutputQualityChecker"/>,
/// tuỳ chọn so lời bằng ASR với kịch bản để bắt câu TTS đọc sai hoặc bị cắt. Ghi "&lt;tên&gt;.qa.json" cạnh video.
/// </summary>
[Service]
public sealed class OutputQualityService(OutputQualityChecker checker, AsrService asr, FfmpegRunner ffmpeg, AppPaths paths)
{
    private const double SpeechError = 0.5, SpeechWarning = 0.2, SentenceCoverage = 0.5;
    private const long MaxCells = 40_000_000;     // bảng căn chỉnh byte: ~40 MB, đủ ~6000 × 6000 từ

    /// <param name="speech">null = không so lời (bước chậm, ~½ thời lượng video với Whisper local).</param>
    public async Task<QaReport> CheckAsync(string video, QaOptions options, IReadOnlyList<ExpectedSpeech>? speech, string? language,
        IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var report = await checker.CheckAsync(video, options, Scale(progress, 0, speech is { Count: > 0 } ? 0.3 : 1), ct);
        if (speech is { Count: > 0 } && report.Duration > 0 && File.Exists(report.Video))
        {
            var items = report.Items.Where(i => !(i.Level == QaLevel.Ok && i.Message.StartsWith("Không phát hiện", StringComparison.Ordinal))).ToList();
            double? rate = null;
            try { rate = await CompareSpeechAsync(report.Video, speech, language, items, Scale(progress, 0.3, 0.7), ct); }
            catch (Exception e) when (e is not OperationCanceledException)
            {
                items.Add(new(QaLevel.Warning, "Không so được lời (nhận diện giọng nói lỗi): " + e.Message));
            }
            if (!items.Any(i => i.Level != QaLevel.Ok)) items.Add(new(QaLevel.Ok, "Không phát hiện lỗi hình/tiếng/lời."));
            report = report with { Items = items, SpeechErrorRate = rate, CheckSeconds = Math.Round((DateTimeOffset.UtcNow - report.CheckedAt).TotalSeconds, 2) };
        }
        // Thư mục chỉ đọc (ổ mạng, thư mục hệ thống) thì vẫn trả kết quả, chỉ thiếu file .qa.json.
        try { if (File.Exists(report.Video)) await OutputQualityChecker.SaveAsync(report, ct); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        return report;
    }

    private async Task<double?> CompareSpeechAsync(string video, IReadOnlyList<ExpectedSpeech> speech, string? language, List<QaItem> items,
        IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var wav = Path.Combine(paths.CacheDir("quality"), Guid.NewGuid().ToString("N") + ".wav");
        Directory.CreateDirectory(Path.GetDirectoryName(wav)!);
        try
        {
            await ffmpeg.RunAsync(new FfmpegJob(["-i", video, "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"], wav, Label: "Tách tiếng để so lời"), null, ct);
            var lang = language is { Length: > 0 } l && !l.Equals("auto", StringComparison.OrdinalIgnoreCase) ? l.Split('-')[0].ToLowerInvariant() : null;
            var transcript = await asr.TranscribeAsync(new AsrRequest(wav, lang), progress, ct);
            var heardText = string.Join(' ', transcript.Segments.Select(s => s.Text));

            var chars = speech.Any(s => s.Text.Any(IsCjk));
            var sentences = speech.Select(s => Tokens(s.Text, chars)).ToList();
            var heard = Tokens(heardText, chars);
            var total = sentences.Sum(s => s.Count);
            if (total == 0) return null;
            if ((long)(total + 1) * (heard.Count + 1) > MaxCells)
            {
                items.Add(new(QaLevel.Ok, "Lời quá dài để so từng câu: bỏ qua so lời."));
                return null;
            }

            var (wrong, matched) = Align([.. sentences.SelectMany(s => s)], heard);
            var rate = (double)wrong / total;
            var unit = chars ? "ký tự" : "từ";
            var pct = rate.ToString("P0", CultureInfo.GetCultureInfo("vi-VN"));
            if (rate > SpeechError) items.Add(new(QaLevel.Error, $"Lời nghe được khác hẳn kịch bản (sai/thiếu {pct} số {unit}): sai ngôn ngữ, giọng hỏng hoặc mất tiếng đọc."));
            else if (rate > SpeechWarning) items.Add(new(QaLevel.Warning, $"Lời nghe được lệch kịch bản nhiều (sai/thiếu {pct} số {unit})."));
            else items.Add(new(QaLevel.Ok, $"Lời khớp kịch bản (sai/thiếu {pct} số {unit}, gồm cả chỗ ASR nghe nhầm)."));

            // Câu đủ dài mà nghe được dưới một nửa: TTS đọc sai, nuốt câu hoặc bị cắt ở cuối video.
            var bad = new List<(int Index, ExpectedSpeech Line)>();
            for (int i = 0, offset = 0; i < sentences.Count; offset += sentences[i].Count, i++)
                if (sentences[i].Count >= 3 && (double)matched.Skip(offset).Take(sentences[i].Count).Count(m => m) / sentences[i].Count < SentenceCoverage)
                    bad.Add((i, speech[i]));
            if (rate <= SpeechError)
            {
                foreach (var (index, line) in bad.Take(8))
                    items.Add(new(QaLevel.Warning, $"Câu {index + 1}/{speech.Count} đọc sai hoặc bị cắt: \"{Short(line.Text)}\".", line.Start));
                if (bad.Count > 8) items.Add(new(QaLevel.Warning, $"… và {bad.Count - 8} câu khác nghe không khớp."));
            }
            return Math.Round(rate, 4);
        }
        finally
        {
            try { File.Delete(wav); } catch (IOException) { }
        }
    }

    /// <summary>Căn chỉnh Levenshtein; trả số từ kỳ vọng bị thay/thiếu (từ ASR nghe thêm, vd. tiếng gốc dưới nền, không tính) và cờ khớp từng từ kỳ vọng.</summary>
    internal static (int Wrong, bool[] Matched) Align(IReadOnlyList<string> expected, IReadOnlyList<string> heard)
    {
        int n = expected.Count, m = heard.Count;
        var back = new byte[(long)(n + 1) * (m + 1)];   // 0 khớp, 1 thay, 2 thiếu (xoá), 3 thừa (chèn)
        var prev = new int[m + 1];
        var cur = new int[m + 1];
        for (var j = 0; j <= m; j++) { prev[j] = j; back[j] = 3; }
        for (var i = 1; i <= n; i++)
        {
            cur[0] = i;
            back[(long)i * (m + 1)] = 2;
            for (var j = 1; j <= m; j++)
            {
                var same = expected[i - 1] == heard[j - 1];
                var diag = prev[j - 1] + (same ? 0 : 1);
                var del = prev[j] + 1;
                var ins = cur[j - 1] + 1;
                byte op = same ? (byte)0 : (byte)1;
                var best = diag;
                if (del < best) { best = del; op = 2; }
                if (ins < best) { best = ins; op = 3; }
                cur[j] = best;
                back[(long)i * (m + 1) + j] = op;
            }
            (prev, cur) = (cur, prev);
        }

        var matched = new bool[n];
        var wrong = 0;
        for (int i = n, j = m; i > 0;)
        {
            var op = j == 0 ? (byte)2 : back[(long)i * (m + 1) + j];
            switch (op)
            {
                case 0: matched[i - 1] = true; i--; j--; break;
                case 1: wrong++; i--; j--; break;
                case 2: wrong++; i--; break;
                default: j--; break;
            }
        }
        return (wrong, matched);
    }

    internal static List<string> Tokens(string text, bool chars)
    {
        var list = new List<string>();
        var word = new StringBuilder();
        foreach (var ch in text.Normalize(NormalizationForm.FormC).ToLowerInvariant())
        {
            if (char.IsLetterOrDigit(ch) && !(chars && IsCjk(ch))) { word.Append(ch); continue; }
            if (word.Length > 0) { list.Add(word.ToString()); word.Clear(); }
            if (chars && IsCjk(ch)) list.Add(ch.ToString());
        }
        if (word.Length > 0) list.Add(word.ToString());
        return list;
    }

    // Hán/Kana: so theo ký tự vì không có khoảng trắng giữa từ (Hangul có khoảng trắng nên vẫn theo từ).
    private static bool IsCjk(char c) => c is >= '\u3040' and <= '\u30ff' or >= '\u3400' and <= '\u4dbf' or >= '\u4e00' and <= '\u9fff' or >= '\uf900' and <= '\ufaff';

    private static string Short(string text) => text.Length <= 60 ? text.Trim() : text[..57].Trim() + "…";

    private static IProgress<ProgressInfo>? Scale(IProgress<ProgressInfo>? parent, double from, double share) => parent is null ? null
        : new ScaledProgress(p => parent.Report(new ProgressInfo(p.Fraction < 0 ? -1 : from + share * Math.Clamp(p.Fraction, 0, 1), p.Message)));

    private sealed class ScaledProgress(Action<ProgressInfo> report) : IProgress<ProgressInfo>
    {
        public void Report(ProgressInfo value) => report(value);
    }

    /// <summary>Đọc kịch bản/phụ đề kỳ vọng: SRT/VTT theo từng cue (có mốc), TXT/DOCX theo đoạn.</summary>
    public static async Task<IReadOnlyList<ExpectedSpeech>> ReadExpectedAsync(string path, ScriptLibrary scripts, CancellationToken ct)
    {
        if (Path.GetExtension(path).ToLowerInvariant() is ".srt" or ".vtt")
            return [.. (await SrtCodec.ParseFileAsync(path, ct)).Cues.Select(c => new ExpectedSpeech(c.Text, c.Start.TotalSeconds))];
        var text = await scripts.ReadAsync(path, ct);
        return [.. text.Split('\n').Select(l => l.Trim()).Where(l => l.Length > 0).Select(l => new ExpectedSpeech(l))];
    }
}

/// <summary>
/// Ngữ cảnh "luồng tự động" (S07, S08, chiến dịch, có bước đăng): pipeline xếp trong phạm vi này bật so lời ở bước kiểm tra thành phẩm
/// (input.qaSpeech) vì không có người xem lại trước khi đăng.
/// </summary>
public static class QualityGate
{
    private static readonly AsyncLocal<bool> Ambient = new();

    public static IDisposable BeginAutomated()
    {
        var previous = Ambient.Value;
        Ambient.Value = true;
        return new Scope(() => Ambient.Value = previous);
    }

    internal static bool IsAutomated(JsonObject input) =>
        Ambient.Value || JobPriority.Current >= JobPriority.Background || JobOwner.Current?.StartsWith("campaign:", StringComparison.Ordinal) == true
        || input["deliver"] is JsonValue v && v.TryGetValue<bool>(out var on) && on;

    private sealed class Scope(Action restore) : IDisposable
    {
        public void Dispose() => restore();
    }
}

public sealed class QualityCheckOptions
{
    /// <summary>So lời bằng ASR; null = chỉ bật ở luồng tự động (input.qaSpeech).</summary>
    public bool? Speech { get; set; }
    /// <summary>Video vốn là ảnh tĩnh/slide: không cảnh báo hình đứng yên.</summary>
    public bool AllowStill { get; set; }
}

/// <summary>
/// Bước `quality_check` sau bước dựng cuối: kiểm tra mọi video của job (state videos/video), ghi .qa.json cạnh từng video.
/// Không bao giờ làm job lỗi: vấn đề tìm thấy chỉ thêm vào state "warnings"; qaErrors &gt; 0 thì bước `deliver` đưa bài về chờ duyệt.
/// </summary>
public sealed class QualityCheckStep(OutputQualityService quality) : PipelineStep<QualityCheckOptions>
{
    public override string Kind => "quality_check";

    protected override async Task<StepOutput> RunAsync(StepContext c, QualityCheckOptions o, CancellationToken ct)
    {
        var videos = (Io.StateOrNull(c, "videos") ?? Io.StateOrNull(c, "video"))?.Split('\n', StringSplitOptions.RemoveEmptyEntries)
            .Where(File.Exists).Distinct(StringComparer.OrdinalIgnoreCase).ToList() ?? [];
        if (videos.Count == 0) return Io.Out([]);

        var speechOn = o.Speech ?? Io.Flag(c, "qaSpeech");
        List<TtsItem>? tts = null;
        if (speechOn && Io.StateOrNull(c, "ttsIndex") is { } index && videos.Count == 1)
            try { tts = await TtsIndex.ReadAsync(index, ct); }
            catch (Exception e) when (e is IOException or JsonException) { }
        var untimed = tts is { Count: > 0 } && tts.All(t => t.Start is null);
        var options = new QaOptions(Io.NumOrNull(c, "expectedSeconds"), untimed ? Io.NumOrNull(c, "dubSeconds") : null, ExportOf(c.Input), o.AllowStill);

        var problems = new List<string>();
        var reports = new List<string>();
        var errors = 0;
        for (var i = 0; i < videos.Count; i++)
        {
            var share = 1.0 / videos.Count;
            var progress = new StepShare(c.Progress, i * share, share);
            try
            {
                var report = await quality.CheckAsync(videos[i], options, tts?.Select(t => new ExpectedSpeech(t.Text, t.Start)).ToList(),
                    Io.StateOrNull(c, "ttsLanguage"), progress, ct);
                reports.Add(OutputQualityChecker.ReportPath(report.Video));
                if (report.HasErrors) errors++;
                var prefix = videos.Count > 1 ? Path.GetFileName(videos[i]) + ": " : "";
                problems.AddRange(report.Problems.Select(p => prefix + p.Line));
            }
            catch (Exception e) when (e is not OperationCanceledException)
            {
                problems.Add($"Không kiểm tra được thành phẩm {Path.GetFileName(videos[i])}: {e.Message}");
            }
        }

        var values = new List<(string, string)> { ("qaReport", string.Join('\n', reports)), ("qaErrors", errors.ToString(CultureInfo.InvariantCulture)) };
        if (problems.Count > 0) values.Add(("warnings", Io.Warnings(c, problems)));
        return Io.Out(values);
    }

    /// <summary>"Xuất cho" của job: ô export trong tuỳ chọn bước (compose, slides, burn…) hoặc hồ sơ Reup (profile.output.export).</summary>
    private static ExportSettings? ExportOf(JsonObject input)
    {
        var nodes = (input["stepOptions"] as JsonObject ?? []).Select(p => (p.Value as JsonObject)?["export"])
            .Append(input["profile"]?["output"]?["export"]);
        foreach (var node in nodes.OfType<JsonObject>())
            try
            {
                if (node.Deserialize<ExportSettings>(JsonSerializerOptions.Web) is { IsOriginal: false } export) return export;
            }
            catch (JsonException) { }
        return null;
    }

    private sealed class StepShare(IProgress<ProgressInfo> parent, double from, double share) : IProgress<ProgressInfo>
    {
        public void Report(ProgressInfo value) =>
            parent.Report(new ProgressInfo(value.Fraction < 0 ? -1 : from + share * Math.Clamp(value.Fraction, 0, 1), value.Message));
    }
}

public sealed class QualityCheckRequest
{
    [Required, Field("Tệp video", Kind = FieldKind.File)] public string InputPath { get; init; } = "";
    [Field("Video ảnh tĩnh / slide / sách nói / nhạc", Help = "Bật để không cảnh báo các đoạn hình đứng yên.")] public bool AllowStill { get; init; }
    [Range(0, 86400), Field("Thời lượng dự kiến (giây)", Help = "0 = không kiểm tra. Lệch quá max(3 %, 1 giây) thì cảnh báo.")] public double ExpectedSeconds { get; init; }
    [Field("Kịch bản / phụ đề để so lời (tuỳ chọn)", Kind = FieldKind.File,
        Help = "TXT, DOCX hoặc SRT. Có file thì nhận diện giọng nói (chậm, ~½ thời lượng video) và báo câu đọc sai hoặc bị cắt.")] public string? ScriptPath { get; init; }
    [Field("Ngôn ngữ lời", Example = "vi", Help = "Mã ngôn ngữ (vi, en, ja…) hoặc auto.")] public string Language { get; init; } = "auto";
}

/// <param name="Path">Video đã kiểm tra (nút "Mở file" mở video để xem đúng mốc bị báo).</param>
/// <param name="Report">File .qa.json cạnh video.</param>
public sealed record QualityCheckResult(string Path, string Report, string Message, IReadOnlyList<QaItem> Items, IReadOnlyList<string> Frames,
    double? Lufs, double? TruePeak, double? SpeechErrorRate, double CheckSeconds);

[Service]
[Operation("media.quality_check", "Kiểm tra thành phẩm", OperationGroup.Media)]
public sealed class QualityCheckOperation(OutputQualityService quality, ScriptLibrary scripts) : IOperationHandler<QualityCheckRequest, QualityCheckResult>
{
    public async Task<QualityCheckResult> HandleAsync(QualityCheckRequest r, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        if (!File.Exists(r.InputPath)) throw new FileNotFoundException("Chọn video hợp lệ.", r.InputPath);
        var speech = r.ScriptPath is { Length: > 0 } script
            ? File.Exists(script) ? await OutputQualityService.ReadExpectedAsync(script, scripts, ct) : throw new FileNotFoundException("Không thấy file kịch bản/phụ đề.", script)
            : null;
        var report = await quality.CheckAsync(r.InputPath, new QaOptions(r.ExpectedSeconds > 0 ? r.ExpectedSeconds : null, AllowStill: r.AllowStill),
            speech, r.Language, progress, ct);
        var errors = report.Items.Count(i => i.Level == QaLevel.Error);
        var warnings = report.Items.Count(i => i.Level == QaLevel.Warning);
        var message = errors + warnings == 0 ? "Không phát hiện lỗi." : $"{errors} lỗi, {warnings} cảnh báo.";
        return new QualityCheckResult(report.Video, OutputQualityChecker.ReportPath(report.Video), message, report.Items, report.Frames,
            report.Lufs, report.TruePeak, report.SpeechErrorRate, report.CheckSeconds);
    }
}
