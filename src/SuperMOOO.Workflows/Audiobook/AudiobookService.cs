using System.Text;
using System.Text.RegularExpressions;
using SuperMOOO.AI.Asr;
using SuperMOOO.AI.Catalog;
using SuperMOOO.AI.Llm;
using SuperMOOO.AI.Translation;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Media.Subtitles;
using SuperMOOO.Workflows.Music;
using SuperMOOO.Workflows.Subtitles;

namespace SuperMOOO.Workflows.Audiobook;

internal static partial class AudiobookStore
{
    internal const int MaxChapters = 500;

    internal static async Task<AudiobookProject> LoadAsync(string path, CancellationToken ct)
    {
        var file = new FileInfo(path);
        if (!file.Exists) throw new FileNotFoundException("Không tìm thấy dự án sách nói.", path);
        if (file.Length > 128 * 1024 * 1024) throw new InvalidDataException("File dự án sách nói quá lớn (tối đa 128 MB).");
        await using var stream = File.OpenRead(path);
        AudiobookProject project;
        try
        {
            project = await JsonSerializer.DeserializeAsync<AudiobookProject>(stream, MusicProjectStore.Json, ct)
                ?? throw new InvalidDataException("Dự án sách nói trống.");
        }
        catch (JsonException e) { throw new InvalidDataException("File dự án sách nói không phải JSON hợp lệ.", e); }
        Validate(project);
        return project;
    }

    internal static async Task SaveAsync(AudiobookProject project, string path, CancellationToken ct)
    {
        Validate(project);
        path = Path.GetFullPath(path);
        if (!path.EndsWith(".json", StringComparison.OrdinalIgnoreCase)) throw new ArgumentException("Dự án sách nói phải dùng đuôi .json.");
        if (File.Exists(path) && (await LoadAsync(path, ct)).Id != project.Id)
            throw new IOException("File đích thuộc dự án khác. Hãy chọn tên file mới.");
        project.UpdatedAt = DateTimeOffset.UtcNow;
        await MusicProjectStore.WriteJsonAsync(path, project, ct);
    }

    internal static void Validate(AudiobookProject project)
    {
        if (project.Version != 1 || !Guid.TryParseExact(project.Id, "N", out _))
            throw new InvalidDataException("Phiên bản hoặc mã dự án sách nói không hợp lệ.");
        if (project.Chapters is null || project.Chapters.Count > MaxChapters || project.Options is null)
            throw new InvalidDataException($"Sách nói tối đa {MaxChapters} chương và cần cấu hình hợp lệ.");
        if (project.Chapters.Any(c => c is null || !Guid.TryParseExact(c.Id, "N", out _) || string.IsNullOrWhiteSpace(c.Title) || c.Title.Length > 300
            || c.Text is null || c.SourceText is null))
            throw new InvalidDataException("Mỗi chương cần mã và tên (tối đa 300 ký tự).");
        if (project.Chapters.Any(c => c.ClipStart is { } s && (!double.IsFinite(s) || s < 0)
            || c.ClipEnd is { } e && (!double.IsFinite(e) || e <= (c.ClipStart ?? 0))))
            throw new InvalidDataException("Đoạn cắt của chương không hợp lệ (điểm cuối phải sau điểm đầu).");
        if (project.Chapters.Select(c => c.Id).Distinct(StringComparer.Ordinal).Count() != project.Chapters.Count)
            throw new InvalidDataException("Mã chương bị trùng.");
        var o = project.Options;
        if (o.Mode is not (AudiobookModes.Keep or AudiobookModes.Translate or AudiobookModes.Retell)
            || o.RetellStyle is not (AudiobookRetellStyles.Summary or AudiobookRetellStyles.Retell or AudiobookRetellStyles.KeyPoints)
            || o.Background is not (AudiobookBackgrounds.Image or AudiobookBackgrounds.Video or AudiobookBackgrounds.Color)
            || o.Visualizer is not (AudiobookVisualizers.None or AudiobookVisualizers.Waves or AudiobookVisualizers.Spectrum)
            || o.Loudness is not (AudiobookLoudness.YouTube or AudiobookLoudness.Acx))
            throw new InvalidDataException("Chế độ lời, kiểu kể lại, loại nền, hình động hoặc chuẩn âm lượng không hợp lệ.");
        if (o.Height is not (720 or 1080) || !Finite(o.Speed, 0.5, 2) || !Finite(o.ChapterGapSeconds, 0, 10)
            || !Finite(o.BgmVolume, 0, 1) || !Finite(o.TitleSeconds, 0, 30) || !HexColor().IsMatch(o.BackgroundColor ?? ""))
            throw new InvalidDataException("Cấu hình: video 720/1080, tốc độ 0,5–2, nghỉ giữa chương 0–10 giây, nhạc nền 0–100 %, tiêu đề 0–30 giây, màu nền dạng #RRGGBB.");
    }

    private static bool Finite(double value, double min, double max) => double.IsFinite(value) && value >= min && value <= max;

    internal static string Assets(string path, AudiobookProject project)
    {
        var result = Path.Combine(Path.GetDirectoryName(Path.GetFullPath(path))!, Path.GetFileNameWithoutExtension(path) + ".assets", project.Id);
        Directory.CreateDirectory(result);
        return result;
    }

    // Đuôi file trung gian renderer tạo trong render\ (WAV chương/sách, concat list, hình chương, ass, text tiêu đề, cues cache, ffmeta).
    private static readonly string[] TempExtensions = [".wav", ".mp4", ".concat", ".ass", ".txt", ".json", ".ffmeta", ".tmp"];

    /// <summary>Thư mục render của dự án (không tạo mới).</summary>
    internal static string RenderFolder(string path, AudiobookProject project) =>
        Path.Combine(Path.GetDirectoryName(Path.GetFullPath(path))!, Path.GetFileNameWithoutExtension(path) + ".assets", project.Id, "render");

    /// <summary>
    /// File trung gian trong render\ của dự án. Chỉ liệt kê đúng thư mục này theo đuôi đã biết và bỏ file trùng đường dẫn xuất cuối,
    /// phòng khi người dùng đặt thư mục xuất trùng thư mục render.
    /// </summary>
    internal static List<FileInfo> TempFiles(string folder, AudiobookProject project)
    {
        if (!Directory.Exists(folder)) return [];
        var keep = new[] { project.OutputVideoPath, project.OutputM4bPath, project.OutputMp3Path, project.ChaptersPath, project.SubtitlePath }
            .Where(p => !string.IsNullOrWhiteSpace(p)).Select(p => Path.GetFullPath(p!)).ToHashSet(StringComparer.OrdinalIgnoreCase);
        return [.. new DirectoryInfo(folder).EnumerateFiles("*", SearchOption.AllDirectories)
            .Where(f => TempExtensions.Contains(f.Extension, StringComparer.OrdinalIgnoreCase) && !keep.Contains(f.FullName))];
    }

    /// <summary>Xoá file trung gian (và thư mục con rỗng); file đang bị khoá thì bỏ qua. Trả số file và byte đã xoá.</summary>
    internal static (int Files, long Bytes) CleanTemp(string folder, AudiobookProject project)
    {
        int files = 0;
        long bytes = 0;
        foreach (var file in TempFiles(folder, project))
        {
            try
            {
                var length = file.Length;
                file.Delete();
                files++;
                bytes += length;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { /* đang dùng, dọn lần sau */ }
        }
        if (Directory.Exists(folder))
            foreach (var dir in Directory.EnumerateDirectories(folder, "*", SearchOption.AllDirectories).OrderByDescending(d => d.Length))
                try { if (!Directory.EnumerateFileSystemEntries(dir).Any()) Directory.Delete(dir); } catch (IOException) { /* thư mục đang mở */ }
        return (files, bytes);
    }

    /// <summary>Đường dẫn + kích thước + giờ sửa: đủ phát hiện file nguồn đổi mà không phải băm file audio hàng giờ.</summary>
    internal static object Stamp(string path)
    {
        var file = new FileInfo(path);
        return new { Path = file.FullName, file.Exists, Length = file.Exists ? file.Length : 0, Modified = file.Exists ? file.LastWriteTimeUtc.Ticks : 0 };
    }

    /// <summary>Tham số cắt đoạn đặt trước -i (tua nhanh theo keyframe audio, mốc trả về tính từ 0).</summary>
    internal static string[] ClipArgs(AudiobookChapter chapter)
    {
        var args = new List<string>();
        if (chapter.ClipStart is > 0) args.AddRange(["-ss", Fmt.N(chapter.ClipStart.Value, 3)]);
        if (chapter.ClipEnd is { } end) args.AddRange(["-t", Fmt.N(end - (chapter.ClipStart ?? 0), 3)]);
        return [.. args];
    }

    internal static string SafeName(string title)
    {
        var invalid = Path.GetInvalidFileNameChars();
        var name = new string(title.Select(c => invalid.Contains(c) ? '_' : c).ToArray()).Trim().TrimEnd('.');
        if (name.Length > 120) name = name[..120].Trim();
        return name.Length == 0 ? "SachNoi" : name;
    }

    [GeneratedRegex("^#[0-9A-Fa-f]{6}$")] private static partial Regex HexColor();
}

/// <summary>ASR một chương (cả file hoặc đoạn cắt), cache theo dấu file + đoạn + ngôn ngữ; pha 1 và phụ đề chế độ giữ nguyên dùng chung.</summary>
[Service]
public sealed class AudiobookTranscriber(AsrService asr, FfmpegRunner ffmpeg, AppPaths paths)
{
    public async Task<IReadOnlyList<SubtitleEntry>> TranscribeAsync(AudiobookChapter chapter, string language, bool reuse, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var source = chapter.SourcePath;
        if (string.IsNullOrWhiteSpace(source) || !File.Exists(source)) throw new FileNotFoundException($"Không tìm thấy file nguồn của chương \"{chapter.Title}\".", source);
        var dir = paths.CacheDir("audiobook_asr");
        Directory.CreateDirectory(dir);
        var cache = Path.Combine(dir, MusicProjectStore.Hash(new { version = 1, stamp = AudiobookStore.Stamp(source), chapter.ClipStart, chapter.ClipEnd, language }) + ".json");
        if (reuse && File.Exists(cache))
        {
            try
            {
                var cached = await SubtitleEntries.ReadAsync(cache, ct);
                if (cached.Count > 0) return cached;
            }
            catch (Exception e) when (e is JsonException or IOException) { /* cache hỏng thì nhận diện lại */ }
        }

        var wav = Path.ChangeExtension(cache, ".wav");
        try
        {
            await ffmpeg.RunAsync(new FfmpegJob([.. AudiobookStore.ClipArgs(chapter), "-i", source, "-map", "0:a:0", "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"], wav,
                Label: "Tách tiếng để nhận diện"), null, ct);
            var transcript = await asr.TranscribeAsync(new AsrRequest(wav, language == "auto" ? null : language, WordTimestamps: false), progress, ct);
            var entries = SubtitleEntries.FromTranscript(transcript).Where(e => e.End > e.Start && e.Text.Trim().Length > 0).ToList();
            if (entries.Count == 0) throw new InvalidOperationException($"Không nhận diện được lời nào trong chương \"{chapter.Title}\".");
            var temporary = cache + ".tmp";
            await SubtitleEntries.WriteAsync(temporary, entries, ct);
            File.Move(temporary, cache, true);
            return entries;
        }
        finally
        {
            try { File.Delete(wav); } catch (IOException) { /* file tạm, dọn lần sau */ }
        }
    }

    /// <summary>Nối lời ASR thành đoạn văn; ngắt đoạn ở khoảng lặng dài để bước đọc lại nghỉ đúng chỗ.</summary>
    public static string ToText(IReadOnlyList<SubtitleEntry> entries)
    {
        var text = new StringBuilder();
        for (var i = 0; i < entries.Count; i++)
        {
            if (i > 0) text.Append(entries[i].Start - entries[i - 1].End >= 1.5 ? "\n\n" : " ");
            text.Append(entries[i].Text.Trim());
        }
        return text.ToString().Trim();
    }
}

[Service]
public sealed partial class AudiobookService(IJobQueue jobs, AudiobookTranscriber transcriber, TranslatorRouter translator,
    LlmProviderRegistry llm, AudiobookRenderer renderer, FfmpegRunner ffmpeg, IMediaProbe probe, AppPaths paths)
{
    public const string JobType = "audiobook";
    private const int LlmChunkChars = 8000;
    private const int TranslateBatch = 40;
    private static readonly SemaphoreSlim[] Gates = Enumerable.Range(0, 16).Select(_ => new SemaphoreSlim(1, 1)).ToArray();

    public Task<AudiobookProject> LoadAsync(string path, CancellationToken ct = default) => AudiobookStore.LoadAsync(path, ct);
    public Task SaveAsync(AudiobookProject project, string path, CancellationToken ct = default) => AudiobookStore.SaveAsync(project, path, ct);
    public Task<List<AudiobookChapter>> ImportAsync(IEnumerable<string> files, CancellationToken ct = default) => AudiobookImporter.ImportAsync(files, ct);

    public async Task<string> EnqueueAsync(string projectPath, bool prepare, CancellationToken ct = default)
    {
        var project = await LoadAsync(projectPath, ct);
        if (project.Chapters.Count == 0) throw new InvalidOperationException("Sách nói chưa có chương. Thêm file audio, video hoặc văn bản trước.");
        if (prepare && project.Options.Mode == AudiobookModes.Keep)
            throw new InvalidOperationException("Chế độ Giữ nguyên audio gốc không cần chuẩn bị lời: bấm Đọc & dựng.");
        return await jobs.EnqueueAsync(new JobRequest(JobType, (prepare ? "Chuẩn bị lời: " : "Sách nói: ") + project.Title,
            new JsonObject { ["projectPath"] = Path.GetFullPath(projectPath), ["phase"] = prepare ? "prepare" : "produce" },
            JobLane.Media, Owner: JobOwner.Screen("S28")), ct);
    }

    public Task RenderAsync(AudiobookProject project, string path, IProgress<ProgressInfo>? progress, CancellationToken ct) =>
        renderer.RenderAsync(project, path, progress, ct);

    /// <summary>Số file và dung lượng trung gian trong thư mục render của dự án (WAV chương/sách, hình chương, cache đọc).</summary>
    public (int Files, long Bytes) MeasureTemp(AudiobookProject project, string path)
    {
        var files = AudiobookStore.TempFiles(AudiobookStore.RenderFolder(path, project), project);
        return (files.Count, files.Sum(f => f.Length));
    }

    /// <summary>Dọn file trung gian; từ chối khi còn tác vụ sách nói đang chạy/chờ (không phân biệt được dự án nên chặn chung).</summary>
    public async Task<(int Files, long Bytes)> CleanTempAsync(AudiobookProject project, string path, CancellationToken ct = default)
    {
        var active = await jobs.ListAsync(new JobQuery(JobType, [JobStatus.Queued, JobStatus.Running], Limit: 1), ct);
        if (active.Count > 0) throw new InvalidOperationException("Đang có tác vụ sách nói chạy hoặc chờ. Đợi xong rồi dọn file tạm.");
        return AudiobookStore.CleanTemp(AudiobookStore.RenderFolder(path, project), project);
    }

    /// <summary>
    /// Tách một chương audio dài thành nhiều chương ở giữa các khoảng lặng (silencedetect). Điểm cắt chọn tham lam từ đầu file:
    /// khoảng lặng đầu tiên cách điểm cắt trước ít nhất minChapter giây, phần còn lại cũng phải đủ minChapter.
    /// silencedetect ghi mốc qua ametadata ra file vì log ffmpeg chỉ giữ 200 dòng cuối.
    /// </summary>
    public async Task<List<AudiobookChapter>> SplitBySilenceAsync(AudiobookChapter chapter, double thresholdDb, double minSilence, double minChapter,
        IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        if (chapter.IsText) throw new InvalidOperationException("Chỉ tách được chương audio/video.");
        if (string.IsNullOrWhiteSpace(chapter.SourcePath) || !File.Exists(chapter.SourcePath)) throw new FileNotFoundException("Không tìm thấy file nguồn của chương.", chapter.SourcePath);
        if (!double.IsFinite(thresholdDb) || thresholdDb is < -70 or > -10 || !double.IsFinite(minSilence) || minSilence is < 0.3 or > 30
            || !double.IsFinite(minChapter) || minChapter is < 30 or > 7200)
            throw new ArgumentException("Ngưỡng lặng -70 đến -10 dB, khoảng lặng 0,3–30 giây, chương tối thiểu 0,5–120 phút.");
        var info = await probe.ProbeAsync(chapter.SourcePath, ct);
        if (info.Audio is null) throw new InvalidDataException("File nguồn không có tiếng.");
        var start = chapter.ClipStart ?? 0;
        var end = Math.Min(chapter.ClipEnd ?? double.MaxValue, info.Duration.TotalSeconds);
        if (end - start < minChapter * 2) throw new InvalidOperationException("Chương ngắn hơn hai lần độ dài chương tối thiểu, không cần tách.");

        var dir = paths.CacheDir("audiobook_split");
        Directory.CreateDirectory(dir);
        var name = Guid.NewGuid().ToString("N") + ".txt";
        var mids = new List<double>();
        try
        {
            await ffmpeg.RunAsync(new FfmpegJob([.. AudiobookStore.ClipArgs(chapter), "-i", chapter.SourcePath, "-map", "0:a:0", "-vn", "-af",
                $"silencedetect=noise={Fmt.N(thresholdDb, 1)}dB:d={Fmt.N(minSilence, 2)},ametadata=mode=print:file={name}", "-f", "null", "-"],
                null, TimeSpan.FromSeconds(end - start), dir, "Dò khoảng lặng"), progress, ct);
            double? silenceStart = null;
            // Không có khoảng lặng nào thì ametadata không ghi file.
            var lines = File.Exists(Path.Combine(dir, name)) ? await File.ReadAllLinesAsync(Path.Combine(dir, name), ct) : [];
            foreach (var line in lines)
            {
                if (Metadata(line, "lavfi.silence_start") is { } s) silenceStart = s;
                else if (Metadata(line, "lavfi.silence_end") is { } e && silenceStart is { } from) { mids.Add(start + (from + e) / 2); silenceStart = null; }
            }
        }
        finally
        {
            try { File.Delete(Path.Combine(dir, name)); } catch (IOException) { /* file tạm */ }
        }

        var cuts = new List<double>();
        var last = start;
        foreach (var mid in mids.Order())
            if (mid - last >= minChapter && end - mid >= minChapter) { cuts.Add(mid); last = mid; }
        if (cuts.Count == 0) throw new InvalidOperationException("Không tìm thấy khoảng lặng phù hợp. Giảm \"Chương tối thiểu\" hoặc \"Khoảng lặng\", hoặc nâng ngưỡng dB.");
        var bounds = cuts.Prepend(start).Append(end).ToList();
        return [.. Enumerable.Range(0, bounds.Count - 1).Select(k => new AudiobookChapter
        {
            Title = $"{chapter.Title} - Phần {k + 1}", SourcePath = chapter.SourcePath, ImagePath = chapter.ImagePath,
            ClipStart = Math.Round(bounds[k], 3), ClipEnd = k == bounds.Count - 2 && chapter.ClipEnd is null ? null : Math.Round(bounds[k + 1], 3)
        })];
    }

    private static double? Metadata(string line, string key) =>
        line.StartsWith(key + "=", StringComparison.Ordinal) && double.TryParse(line.AsSpan(key.Length + 1), NumberStyles.Float, CultureInfo.InvariantCulture, out var v) ? v : null;

    /// <summary>Pha 1: ASR (chương audio) rồi dịch hoặc kể lại; lưu sau từng chương để huỷ giữa chừng vẫn giữ phần đã xong.</summary>
    public async Task PrepareAsync(AudiobookProject project, string path, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        AudiobookStore.Validate(project);
        var o = project.Options;
        if (o.Mode == AudiobookModes.Keep) throw new InvalidOperationException("Chế độ Giữ nguyên audio gốc không cần chuẩn bị lời.");
        var target = LanguageCatalog.LocaleCode(o.TargetLanguage);
        if (target == "auto") throw new ArgumentException("Chọn ngôn ngữ đích.");
        var source = LanguageCatalog.LocaleCode(o.SourceLanguage);
        var count = project.Chapters.Count;
        for (var i = 0; i < count; i++)
        {
            ct.ThrowIfCancellationRequested();
            var chapter = project.Chapters[i];
            var label = $"Chương {i + 1}/{count}: {chapter.Title}";
            if (!chapter.IsText)
            {
                progress?.Report(new ProgressInfo((double)i / count, "Nhận diện lời " + label));
                chapter.SourceText = AudiobookTranscriber.ToText(await transcriber.TranscribeAsync(chapter, source.Split('-')[0], o.ReuseCache, null, ct));
            }
            if (string.IsNullOrWhiteSpace(chapter.SourceText)) throw new InvalidOperationException($"Chương \"{chapter.Title}\" không có lời gốc.");
            var key = PreparedKey(chapter, o);
            if (chapter.PreparedKey == key && chapter.Text.Trim().Length > 0) continue;
            progress?.Report(new ProgressInfo((i + 0.3) / count, (o.Mode == AudiobookModes.Translate ? "Dịch " : "Viết lại ") + label));
            chapter.Text = o.Mode == AudiobookModes.Translate
                ? await TranslateAsync(chapter.SourceText, source, target, string.IsNullOrWhiteSpace(o.TranslationContext) ? $"Sách nói: {project.Title}" : o.TranslationContext, ct)
                : await RetellAsync(chapter, project.Title, target, o, ct);
            chapter.PreparedKey = key;
            await SaveAsync(project, path, ct);
            progress?.Report(new ProgressInfo((i + 1.0) / count, "Xong " + label));
        }
        await SaveAsync(project, path, ct);
        progress?.Report(new ProgressInfo(1, "Đã chuẩn bị lời. Kiểm tra, sửa lời từng chương rồi bấm Đọc & dựng."));
    }

    internal static string PreparedKey(AudiobookChapter chapter, AudiobookOptions o) => MusicProjectStore.Hash(new
    {
        version = 1, o.Mode, o.SourceLanguage, o.TargetLanguage,
        context = o.Mode == AudiobookModes.Translate ? o.TranslationContext : null,
        style = o.Mode == AudiobookModes.Retell ? o.RetellStyle : null,
        extra = o.Mode == AudiobookModes.Retell ? o.RetellExtra : null,
        source = MusicProjectStore.Hash(chapter.SourceText)
    });

    private async Task<string> TranslateAsync(string text, string source, string target, string context, CancellationToken ct)
    {
        // Dịch theo khối đọc (~300 ký tự, giữ ranh giới đoạn) để kết quả nghỉ đúng chỗ khi TTS chia lại.
        var blocks = SubtitleTimingGenerator.SplitSpeech(text);
        var result = new StringBuilder();
        foreach (var batch in blocks.Chunk(TranslateBatch))
        {
            var translated = await translator.TranslateAsync(batch.Select(b => b.Text).ToList(), new TranslateOptions(source, target, context), ct);
            if (translated.Count != batch.Length) throw new InvalidOperationException($"Bộ dịch trả {translated.Count} câu cho {batch.Length} câu nguồn.");
            for (var k = 0; k < batch.Length; k++)
            {
                result.Append(translated[k].Trim());
                if (batch[k].PauseAfter is { } pause) result.Append(' ').Append(SubtitleTimingGenerator.PauseTagText(pause));
                result.Append(batch[k].EndsParagraph ? "\n\n" : " ");
            }
        }
        return result.ToString().Trim();
    }

    private async Task<string> RetellAsync(AudiobookChapter chapter, string book, string target, AudiobookOptions o, CancellationToken ct)
    {
        var provider = string.IsNullOrWhiteSpace(o.LlmProvider) ? llm.Selected : llm.Get(o.LlmProvider);
        var model = string.IsNullOrWhiteSpace(o.LlmModel) ? null : o.LlmModel;
        var language = LanguageCatalog.TextLanguage(target);
        var task = o.RetellStyle switch
        {
            AudiobookRetellStyles.Retell => "Kể lại đầy đủ nội dung bằng giọng văn khác (câu chữ mới, mạch lạc, tự nhiên khi đọc to), giữ đủ tình tiết và ý, không bỏ sót, không thêm chi tiết mới.",
            AudiobookRetellStyles.KeyPoints => "Trình bày các ý chính thành văn nói: mỗi ý một đoạn ngắn 1–3 câu, mở đầu bằng một câu dẫn ngắn. Không dùng gạch đầu dòng hay đánh số.",
            _ => "Tóm tắt thành một bài kể ngắn gọn khoảng 10–15% độ dài gốc, giữ mạch chính và các chi tiết quan trọng."
        };
        var system = "Bạn biên tập kịch bản sách nói. " + task + $" Viết hoàn toàn bằng {language}. " +
            "Văn bản sẽ được đọc thành giọng nói: không markdown, không tiêu đề, không ghi chú, không emoji, không lời bình về yêu cầu; chỉ trả về nội dung. " +
            "Ngắt đoạn bằng một dòng trống." + (string.IsNullOrWhiteSpace(o.RetellExtra) ? "" : " Yêu cầu thêm của người dùng: " + o.RetellExtra.Trim());
        var chunks = TextChunker.Split(chapter.SourceText, LlmChunkChars);
        var parts = new List<string>();
        for (var i = 0; i < chunks.Count; i++)
        {
            var user = new StringBuilder($"Sách: {book}\nChương: {chapter.Title}");
            if (chunks.Count > 1) user.Append($"\nPhần {i + 1}/{chunks.Count} của chương.");
            if (o.RetellStyle == AudiobookRetellStyles.Retell && parts.Count > 0)
                user.Append("\nĐoạn đã kể ngay trước (chỉ để nối mạch, không lặp lại): ").Append(parts[^1][Math.Max(0, parts[^1].Length - 600)..]);
            user.Append("\n\nNội dung gốc:\n").Append(chunks[i]);
            parts.Add(await CompleteAsync(provider, model, system, user.ToString(), ct));
        }
        if (o.RetellStyle == AudiobookRetellStyles.Retell || parts.Count == 1) return string.Join("\n\n", parts);
        // Tóm tắt nhiều phần: gộp lại một lượt để thành bài liền mạch thay vì nhiều bản tóm tắt rời.
        return await CompleteAsync(provider, model, system,
            $"Sách: {book}\nChương: {chapter.Title}\nGộp các bản tóm tắt từng phần dưới đây thành một bài liền mạch theo đúng yêu cầu.\n\n" + string.Join("\n\n", parts), ct);
    }

    private static async Task<string> CompleteAsync(ILlmProvider provider, string? model, string system, string user, CancellationToken ct)
    {
        var result = await provider.CompleteAsync(new LlmRequest([new(ChatRole.System, system), new(ChatRole.User, user)],
            Model: model, MaxTokens: 8192, Temperature: 0.7), ct);
        var text = Markup().Replace(Fence().Replace(result.Text.Trim(), ""), "").Trim();
        if (text.Length == 0) throw new InvalidOperationException("AI trả về nội dung rỗng.");
        return AudiobookImporter.NormalizeText(text);
    }

    internal static SemaphoreSlim Gate(string path) => Gates[(uint)StringComparer.OrdinalIgnoreCase.GetHashCode(Path.GetFullPath(path)) % (uint)Gates.Length];

    [GeneratedRegex(@"^```[a-zA-Z]*\s*$", RegexOptions.Multiline)] private static partial Regex Fence();
    // Dấu markdown đọc thành tiếng ("sao sao", "thăng") nếu để lại.
    [GeneratedRegex(@"\*\*|__|^\s*#{1,6}\s*|^\s*[-*•]\s+", RegexOptions.Multiline)] private static partial Regex Markup();
}

[Service(As = [typeof(IJobHandler)])]
public sealed class AudiobookJobHandler(IServiceProvider services) : IJobHandler
{
    public string Type => AudiobookService.JobType;

    public async Task<JsonNode?> RunAsync(JobContext context, CancellationToken ct)
    {
        // JobQueue tạo toàn bộ handler; chỉ lấy dịch vụ cần queue sau khi queue đã khởi tạo.
        var service = services.GetRequiredService<AudiobookService>();
        var path = context.Payload["projectPath"]?.GetValue<string>() ?? throw new InvalidDataException("Thiếu đường dẫn dự án sách nói.");
        var gate = AudiobookService.Gate(path);
        await gate.WaitAsync(ct);
        try
        {
            var project = await service.LoadAsync(path, ct);
            if (context.Payload["phase"]?.GetValue<string>() == "prepare")
            {
                await service.PrepareAsync(project, path, context.Progress, ct);
                return new JsonObject { ["projectPath"] = path };
            }
            await service.RenderAsync(project, path, context.Progress, ct);
            var warnings = project.OutputVideoPath is { } video
                ? await Media.Ffmpeg.ExportPlan.CheckAsync(services.GetRequiredService<IMediaProbe>(), project.Options.Export, video, null, ct) : [];
            return new JsonObject { ["projectPath"] = path, ["outputPath"] = project.OutputVideoPath ?? project.OutputM4bPath ?? project.OutputMp3Path,
                ["state"] = warnings.Count > 0 ? new JsonObject { ["warnings"] = string.Join('\n', warnings) } : null };
        }
        finally { gate.Release(); }
    }
}
