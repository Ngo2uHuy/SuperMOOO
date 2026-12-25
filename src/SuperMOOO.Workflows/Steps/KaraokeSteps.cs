using System.ComponentModel.DataAnnotations;
using System.Text;
using System.Text.RegularExpressions;
using SuperMOOO.AI.Asr;
using SuperMOOO.AI.Llm;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Media.Subtitles;
using SuperMOOO.Workflows.Karaoke;
using SuperMOOO.Workflows.Subtitles;

namespace SuperMOOO.Workflows.Steps;

public sealed class KaraokeLyricsOptions
{
    public string Language { get; set; } = "auto";
    public string Lyrics { get; set; } = "";
    public string? Model { get; set; }
    /// <summary>Không dán lời thì tra LRCLIB theo tên bài/nghệ sĩ/thời lượng.</summary>
    public bool OnlineLyrics { get; set; } = true;
    /// <summary>Chỉ áp dụng khi chữ cuối cùng là của ASR: nhờ LLM sửa từ nghe nhầm (giữ nguyên số dòng/số từ).</summary>
    public bool AiSpellFix { get; set; }
    public string? LlmProvider { get; set; }
    public string? LlmModel { get; set; }
}

/// <summary>
/// Nhận diện lời trên track giọng đã tách (nhạc nền làm Whisper đoán sai) rồi chọn nguồn chữ: lời dán &gt; LRCLIB &gt; phụ đề người đăng &gt; lời trong
/// mô tả video &gt; chữ ASR. Nguồn ngoài phải khớp đủ với chữ ASR mới dùng (tránh nhầm bài). Ghi state "karaokeLines" và "karaokePrepared"
/// (để S27 duyệt/sửa lời rồi dựng lại không phải nhận diện lại).
/// </summary>
public sealed partial class KaraokeLyricsStep(AsrService asr, IDownloader downloader, LrcLibClient lrclib, LlmProviderRegistry llm) : PipelineStep<KaraokeLyricsOptions>
{
    // Whisper chỉ giữ ~223 token prompt. Vài dòng đầu lời đủ gợi đúng chữ viết (vd. phồn thể) và chính tả; chữ viết liền tốn nhiều token/ký tự hơn.
    private const int PromptChars = 300, UnspacedPromptChars = 90;
    // Tỉ lệ khớp tối thiểu với chữ ASR để tin lời ngoài: LRCLIB/mô tả có thể là bài trùng tên, phụ đề có thể là bản dịch.
    private const double MinOnline = 0.5, MinDescription = 0.4, MinSubtitle = 0.3;
    private const int MaxRetries = 20;

    public override string Kind => "karaoke_lyrics";

    protected override async Task<StepOutput> RunAsync(StepContext c, KaraokeLyricsOptions o, CancellationToken ct)
    {
        var pasted = KaraokeService.SplitLyrics(o.Lyrics);
        var language = o.Language is { Length: > 0 } l && l != "auto" ? l : null;
        var warnings = new List<string>();
        var vocals = Io.State(c, "vocalsAudio");
        var title = Io.StateOrNull(c, "sourceTitle") ?? Path.GetFileNameWithoutExtension(Io.Source(c));
        // Tra LRCLIB song song với nhận diện; chỉ gửi tên bài, nghệ sĩ, thời lượng.
        var online = pasted.Count == 0 && o.OnlineLyrics
            ? lrclib.FindAsync(SongTitle.Guesses(title, Io.StateOrNull(c, "sourceTrack"), Io.StateOrNull(c, "sourceArtist"), Io.StateOrNull(c, "sourceUploader")),
                Io.NumOrNull(c, "duration") ?? 0, ct)
            : null;
        List<string>? subtitle = null;
        if (pasted.Count == 0 && Io.StateOrNull(c, "sourceUrl") is { } url) subtitle = await SubtitleLyricsAsync(url, language, ct);

        var activity = await Task.Run(() => VocalActivity.Read(vocals), ct);
        var transcript = await TranscribeAsync(c, vocals, activity, language, o.Model, Prompt(pasted.Count > 0 ? pasted : subtitle ?? [], language), ct);
        if (activity is not null) transcript = activity.SnapOnsets(transcript);
        var resolved = language ?? (string.IsNullOrWhiteSpace(transcript.Language) ? "en" : transcript.Language);

        var prepared = new KaraokePrepared { Source = Io.Source(c), Title = title, Language = resolved, Transcript = transcript };
        KaraokeLines? result = null;
        if (pasted.Count > 0)
        {
            result = Use(LyricsSources.Pasted, pasted, null, "lời dán");
            if (result.MatchedRatio < 0.3)
                warnings.Add($"Lời dán chỉ khớp {result.MatchedRatio:P0} với giọng hát: nhiều câu là mốc ước lượng. Kiểm tra lại lời hoặc ngôn ngữ đã chọn.");
        }

        if (result is null && online is not null)
        {
            if (await online is not { } candidates)
                warnings.Add("Không tra được lời trên LRCLIB (lỗi mạng hoặc hết giờ chờ): dùng nguồn lời khác.");
            else
                foreach (var song in candidates)
                {
                    var r = LyricAligner.Build(transcript, song.Lines, resolved, song.Starts);
                    if (r.MatchedRatio >= MinOnline)
                    {
                        var lag = song.Starts is null ? "" : string.Create(CultureInfo.InvariantCulture, $", lệch {r.Offset:+0.0;-0.0;0} s");
                        result = Use(LyricsSources.LrcLib, song.Lines, song.Starts, $"LRCLIB \"{song.Track} – {song.Artist}\"{lag}", r);
                        break;
                    }

                    warnings.Add($"Lời LRCLIB \"{song.Track} – {song.Artist}\" chỉ khớp {r.MatchedRatio:P0} với giọng hát (có thể khác bài/bản): không dùng.");
                }
        }

        if (result is null && subtitle is { Count: > 0 })
        {
            var r = LyricAligner.Build(transcript, subtitle, resolved);
            if (r.MatchedRatio >= MinSubtitle) result = Use(LyricsSources.Subtitle, subtitle, null, "phụ đề của video", r);
        }

        if (result is null && DescriptionLyrics.Extract(Io.StateOrNull(c, "sourceDescription")) is { Count: > 0 } described)
        {
            var r = LyricAligner.Build(transcript, described, resolved);
            if (r.MatchedRatio >= MinDescription) result = Use(LyricsSources.Description, described, null, "mô tả video", r);
        }

        if (result is null)
        {
            result = Use(LyricsSources.Asr, [], null, "AI nghe (Whisper)");
            warnings.Add("Chưa có lời bài hát, chữ do AI nghe nên có thể sai; dán lời để chính xác.");
        }

        var lines = activity?.Refine(result.Lines) ?? result.Lines;
        if (lines.Count == 0)
            throw new InvalidOperationException("Không nhận diện được lời hát trong bài này. Hãy dán lời bài hát để khớp.");
        var fixes = prepared.LyricsSource == LyricsSources.Asr && o.AiSpellFix
            ? await SpellFixAsync(c, o, title, resolved, lines, warnings, ct) : null;
        if (fixes is not null)
        {
            prepared.SourceNote = "AI nghe + AI sửa chính tả";
            lines = [.. lines.Select((x, i) => x with { Text = fixes[i].Text })];
        }

        warnings.Insert(0, $"Nguồn lời: {prepared.SourceNote}.");
        prepared.Warnings = warnings;
        prepared.Lines = [.. lines.Select((x, i) => new KaraokePreparedLine(x.Start.TotalSeconds, x.End.TotalSeconds, x.Text,
            prepared.LyricsSource == LyricsSources.Asr ? [.. (x.Words ?? []).Where(w => w.Probability < 0.5).Select(w => w.Text.Trim())] : [],
            fixes?[i].Changes))];
        if (prepared.Lyrics.Count == 0) prepared.Lyrics = [.. lines.Select(x => x.Text)];

        var file = Io.Work(c, "karaoke_lines.json");
        await SubtitleEntries.WriteAsync(file, SubtitleEntries.FromDocument(new SubtitleDocument(lines)), ct);
        var preparedFile = Io.Work(c, "karaoke_prepared.json");
        await prepared.SaveAsync(preparedFile, ct);
        return Io.Out([("karaokeLines", file), ("karaokePrepared", preparedFile), ("lyricsLanguage", resolved), ("lyricsSource", prepared.LyricsSource),
            ("warnings", Io.Warnings(c, warnings))], file);

        KaraokeLines Use(string source, IReadOnlyList<string> lyrics, IReadOnlyList<double>? starts, string note, KaraokeLines? built = null)
        {
            prepared.LyricsSource = source;
            prepared.SourceNote = note;
            prepared.Lyrics = [.. lyrics];
            prepared.LineStarts = starts?.ToList();
            return built ?? LyricAligner.Build(transcript, lyrics, resolved, starts);
        }
    }

    /// <summary>Lỗi/timeout LLM không làm hỏng bước: giữ chữ ASR và ghi cảnh báo (vào S16 kiểm tra nhà cung cấp AI).</summary>
    private async Task<IReadOnlyList<SpellFixedLine>?> SpellFixAsync(StepContext c, KaraokeLyricsOptions o, string title, string language,
        IReadOnlyList<SubtitleCue> lines, List<string> warnings, CancellationToken ct)
    {
        if (lines.Count == 0) return null;
        c.Progress.Report(new ProgressInfo(-1, "AI sửa chính tả lời"));
        try
        {
            var provider = string.IsNullOrWhiteSpace(o.LlmProvider) ? llm.Selected : llm.Get(o.LlmProvider);
            var model = string.IsNullOrWhiteSpace(o.LlmModel) ? null : o.LlmModel;
            var fixes = await LyricsSpellFixer.FixAsync(provider, model, title, Io.StateOrNull(c, "sourceArtist"), language, [.. lines.Select(x => x.Text)], ct);
            var changed = fixes.Sum(f => f.Changes.Count);
            warnings.Add(changed == 0 ? "AI sửa chính tả không đổi từ nào." : $"AI đã sửa {changed} từ (tô màu ở cột \"Từ AI sửa\"): nghe lại và kiểm tra.");
            return fixes;
        }
        catch (Exception ex) when (ex is not OperationCanceledException || !ct.IsCancellationRequested)
        {
            warnings.Add("Không sửa chính tả bằng AI được (" + ex.Message + "): giữ chữ AI nghe. Kiểm tra nhà cung cấp AI ở Cài đặt (S16).");
            return null;
        }
    }

    /// <summary>
    /// Lượt 1 cả bài (VAD bật). Bỏ đoạn ảo giác (câu kiểu "hãy subscribe…", log-xác suất &lt; -1, rơi vào chỗ track giọng im lặng). Lượt 2: mỗi đoạn có
    /// tiếng hát mà lượt 1 bỏ sót (≥ 2 s) được nhận diện riêng, tắt VAD, ngôn ngữ cố định theo lượt 1. Đo trên bài 275 s: lượt 1 sót 134–142 s và
    /// 228–245 s, nhận diện riêng từng đoạn lấy lại đúng lời.
    /// </summary>
    private async Task<Transcript> TranscribeAsync(StepContext c, string vocals, VocalActivity? activity, string? language, string? model, string? prompt,
        CancellationToken ct)
    {
        var request = new AsrRequest(vocals, language is null ? null : LyricAligner.Primary(language), model, WordTimestamps: true, VadFilter: true, Prompt: prompt,
            // Bài hát lặp điệp khúc: không nối ngữ cảnh câu trước để Whisper khỏi lặp/bịa chữ; 2 s im lặng thì bỏ đoạn ảo giác.
            ConditionOnPreviousText: false, HallucinationSilenceThreshold: 2.0f);
        var first = await asr.TranscribeAsync(request, c.Progress, ct);
        var segments = Clean(first.Segments, activity, 0).ToList();
        if (activity is null) return first with { Segments = segments };

        var fixedLanguage = request.Language ?? (string.IsNullOrWhiteSpace(first.Language) ? null : first.Language);
        // Vòng 2: đoạn vẫn sót sau vòng 1 nghe lại kèm prompt là lời nghe được ngay trước đó. Đo trên bài 296 s: đoạn cao trào 237–244 s
        // (gào, bè dày) không prompt thì Whisper chỉ ra câu ảo giác "subscribe…" (bị lọc), có lời câu trước làm prompt thì ra đúng cả câu.
        var used = 0;
        for (var round = 0; round < 2 && used < MaxRetries; round++)
        {
            var gaps = activity.Uncovered(segments.SelectMany(Spans), 2.0).Take(MaxRetries - used).ToList();
            for (var n = 0; n < gaps.Count; n++, used++)
            {
                c.Progress.Report(new ProgressInfo(-1, $"Nghe lại đoạn bị sót {n + 1}/{gaps.Count}" + (round > 0 ? " (lượt 2)" : "")));
                var (start, end) = (Math.Max(0, gaps[n].Start - 0.5), gaps[n].End + 0.5);
                var context = round == 0 ? null
                    : Prompt([.. segments.Where(s => s.End.TotalSeconds <= start + 0.5).OrderBy(s => s.Start).TakeLast(3).Select(s => s.Text)], fixedLanguage);
                if (round > 0 && context is null) continue;
                var clip = Io.Work(c, $"retry_{used}.wav");
                await File.WriteAllBytesAsync(clip, activity.Clip(start, end), ct);
                try
                {
                    var again = await asr.TranscribeAsync(request with { AudioPath = clip, Language = fixedLanguage, VadFilter = false, Prompt = context }, null, ct);
                    segments.AddRange(Clean(again.Segments, activity, start).Where(s => s.Start.TotalSeconds < end && s.End.TotalSeconds > start));
                }
                finally
                {
                    File.Delete(clip);
                }
            }
        }

        // Đoạn nghe lại cắt sớm 0,5 s nên từ đầu của nó (Whisper đặt sát đầu đoạn cắt) có thể chồng lên từ cuối đoạn trước: bắt đầu từ chỗ đó hết.
        var ordered = segments.OrderBy(s => s.Start).ToList();
        for (var i = 1; i < ordered.Count; i++)
        {
            if (ordered[i].Words is not { Count: > 0 } w || ordered[i - 1].Words is not { Count: > 0 } before) continue;
            var end = before[^1].End;
            if (w[0].Start < end && end < w[0].End)
                ordered[i] = ordered[i] with { Start = end, Words = [w[0] with { Start = end }, .. w.Skip(1)] };
        }

        return first with { Segments = [.. ordered.Select((s, i) => s with { Index = i + 1 })] };

        static IEnumerable<(double, double)> Spans(TranscriptSegment s) => s.Words is { Count: > 0 } w
            ? w.Select(x => (x.Start.TotalSeconds, x.End.TotalSeconds)) : [(s.Start.TotalSeconds, s.End.TotalSeconds)];
    }

    private static IEnumerable<TranscriptSegment> Clean(IEnumerable<TranscriptSegment> segments, VocalActivity? activity, double shift)
    {
        var by = TimeSpan.FromSeconds(shift);
        foreach (var s in segments)
        {
            if (AsrHallucinations.IsHallucination(s.Text) || s.AvgLogprob < -1) continue;
            var moved = shift == 0 ? s : s with
            {
                Start = s.Start + by, End = s.End + by, Words = s.Words?.Select(w => w with { Start = w.Start + by, End = w.End + by }).ToList()
            };
            if (activity is not null && activity.VoicedRatio(moved.Start.TotalSeconds, moved.End.TotalSeconds) < 0.1) continue;
            yield return moved;
        }
    }

    private async Task<List<string>?> SubtitleLyricsAsync(string url, string? language, CancellationToken ct)
    {
        try
        {
            var srt = await downloader.FetchSubtitleAsync(url, SubtitleLanguages(language), ct);
            return srt is null ? null : CleanSubtitle(SrtCodec.Parse(srt));
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            return null;   // phụ đề chỉ là đường tắt: lỗi thì để Whisper tự nhận diện
        }
    }

    internal static IReadOnlyList<string> SubtitleLanguages(string? language) => language?.ToLowerInvariant() switch
    {
        null => ["all", "-live_chat"],
        "vi" => ["vi.*"],
        "en" => ["en.*"],
        "zh" or "zh-cn" => ["zh-Hans", "zh-CN", "zh"],
        "zh-tw" => ["zh-TW", "zh-Hant", "zh-HK"],
        "yue" => ["yue", "zh-HK"],
        var other => [LyricAligner.Primary(other)]
    };

    [GeneratedRegex(@"\{\\[^}]*\}|<[^>]+>")]
    private static partial Regex SubtitleTags();
    [GeneratedRegex(@"\[[^\]]*\]|\([^)]*\)")]
    private static partial Regex SubtitleNotes();

    /// <summary>Mỗi cue một dòng; bỏ thẻ định dạng, ký hiệu nhạc, chú thích [Music] và dòng lặp liên tiếp.</summary>
    internal static List<string> CleanSubtitle(SubtitleDocument document)
    {
        var lines = new List<string>();
        foreach (var cue in document.Cues)
        {
            var text = SubtitleNotes().Replace(SubtitleTags().Replace(cue.Text, ""), "");
            text = string.Join(' ', text.Split(['\n', '\r', '♪', '♫', '#'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries));
            if (text.Length > 0 && (lines.Count == 0 || lines[^1] != text)) lines.Add(text);
        }

        return lines;
    }

    private static string? Prompt(IReadOnlyList<string> lyrics, string? language)
    {
        if (lyrics.Count == 0) return null;
        var max = language is not null && !LyricAligner.IsSpaced(language) ? UnspacedPromptChars : PromptChars;
        var sb = new StringBuilder();
        foreach (var line in lyrics)
        {
            if (sb.Length > 0 && sb.Length + line.Length + 1 > max) break;
            sb.Append(sb.Length > 0 ? " " : "").Append(line.Length > max ? line[..max] : line);
        }

        return sb.ToString();
    }
}

public sealed class KaraokeAlignOptions
{
    /// <summary>karaoke_prepared.json của pha "Chuẩn bị lời".</summary>
    public string Prepared { get; set; } = "";
    /// <summary>Lời đã duyệt/sửa, mỗi dòng một câu; trống thì dùng lời lúc chuẩn bị.</summary>
    public string Lyrics { get; set; } = "";
}

/// <summary>Pha "Dựng video" của S27: khớp lại lời đã sửa với transcript đã lưu (không nhận diện lại), chỉnh mốc theo track giọng (cache tách giọng).</summary>
public sealed class KaraokeAlignStep : PipelineStep<KaraokeAlignOptions>
{
    public override string Kind => "karaoke_align";

    protected override async Task<StepOutput> RunAsync(StepContext c, KaraokeAlignOptions o, CancellationToken ct)
    {
        var p = await KaraokePrepared.LoadAsync(o.Prepared, ct);
        if (p.Transcript is null) throw new InvalidDataException("File chuẩn bị lời thiếu transcript. Bấm \"Chuẩn bị lời\" lại.");
        var lyrics = KaraokeService.SplitLyrics(o.Lyrics);
        if (lyrics.Count == 0) lyrics = p.Lyrics;
        // Mốc LRC theo từng dòng: còn dùng được khi người dùng chỉ sửa chữ, không thêm/bớt dòng.
        var starts = p.LineStarts is { } s && s.Count == lyrics.Count ? s : null;
        var activity = await Task.Run(() => VocalActivity.Read(Io.State(c, "vocalsAudio")), ct);
        // File chuẩn bị cũ lưu mốc Whisper chưa chỉnh; chỉnh lại không đổi gì với file mới.
        var result = LyricAligner.Build(activity?.SnapOnsets(p.Transcript) ?? p.Transcript, lyrics, p.Language, starts);
        var lines = activity?.Refine(result.Lines) ?? result.Lines;
        if (lines.Count == 0) throw new InvalidOperationException("Lời bài hát trống: nhập lời ở bảng duyệt rồi dựng lại.");

        var file = Io.Work(c, "karaoke_lines.json");
        await SubtitleEntries.WriteAsync(file, SubtitleEntries.FromDocument(new SubtitleDocument(lines)), ct);
        var values = new List<(string, string)> { ("karaokeLines", file), ("lyricsLanguage", p.Language), ("sourceTitle", p.Title ?? "") };
        if (p.NeedsReview && lyrics.SequenceEqual(p.Lyrics))
            values.Add(("warnings", Io.Warnings(c, ["Lời do AI nghe, chưa sửa chữ nào: có thể còn sai."])));
        return Io.Out(values, file);
    }
}

public sealed class KaraokeRenderOptions
{
    [RegularExpression("source|video|image|color", ErrorMessage = "Background phải là source, video, image hoặc color.")]
    public string Background { get; set; } = KaraokeBackground.Source;
    public string? BackgroundPath { get; set; }
    public string BackgroundColor { get; set; } = "#101828";
    public bool Zoom { get; set; } = true;
    [Range(0.0, 0.3)] public double VocalVolume { get; set; }
    public string TextColor { get; set; } = "#FFFFFF";
    public string SungColor { get; set; } = "#FF6600";
    public string? FontName { get; set; }
    public bool ShowTitle { get; set; }
    public string? Title { get; set; }
    /// <summary>Đổi tone nhạc (bán cung), không đổi tốc độ.</summary>
    [Range(-6, 6)] public int PitchSemitones { get; set; }
    /// <summary>Tốc độ bài (%), không đổi tone; mọi mốc lời chia theo hệ số này.</summary>
    [Range(80, 120)] public int TempoPercent { get; set; } = 100;
    /// <summary>Preset "Xuất cho"; null = khung theo nền (cạnh ngắn ≤ 1080) như trước.</summary>
    public ExportSettings? Export { get; set; }
    /// <summary>Chỉnh lệch lời (giây, dương = chữ chạy trễ hơn), cộng vào mọi mốc trước khi xuất ASS/LRC.</summary>
    [Range(-1.0, 1.0)] public double LyricsOffset { get; set; }
}

/// <summary>Xuất video karaoke (nền + nhạc không lời [+ giọng gốc nhỏ] + phụ đề tô theo từ), nhạc không lời WAV, phụ đề .ass và .lrc.</summary>
public sealed class KaraokeRenderStep(FfmpegRunner ffmpeg, IMediaProbe probe, EncoderDetector encoders, IRuntimeResources resources,
    IOutputRegistry outputs) : PipelineStep<KaraokeRenderOptions>
{
    private const int Fps = 30;
    private const string AssName = "karaoke.ass";

    public override string Kind => "karaoke_render";

    protected override async Task<StepOutput> RunAsync(StepContext c, KaraokeRenderOptions o, CancellationToken ct)
    {
        var tempo = o.TempoPercent / 100.0;
        var duration = Io.Num(c, "duration") / tempo;
        var background = Io.State(c, "backgroundAudio");
        var vocals = o.VocalVolume > 0 ? Io.State(c, "vocalsAudio") : null;
        var language = Io.StateOrNull(c, "lyricsLanguage") ?? "en";
        var spaced = LyricAligner.IsSpaced(language);
        // Link không nhập tên bài thì dùng tiêu đề video từ bước tải.
        var title = o.Title ?? (o.ShowTitle ? Io.StateOrNull(c, "sourceTitle") : null);
        var cues = Scale(SubtitleEntries.ToDocument(await SubtitleEntries.ReadAsync(Io.State(c, "karaokeLines"), ct), useTranslation: false).Cues, tempo, o.LyricsOffset);

        var visual = o.Background == KaraokeBackground.Source ? Io.Source(c) : o.BackgroundPath;
        if (o.Background == KaraokeBackground.Source && Io.StateOrNull(c, "hasVideo") != "True")
            throw new InvalidOperationException("Bài hát là file âm thanh, không có hình: chọn video khác, ảnh hoặc màu làm nền.");
        if (o.Background is KaraokeBackground.Video or KaraokeBackground.Image && (visual is null || !File.Exists(visual)))
            throw new FileNotFoundException("Không tìm thấy file nền.", visual);
        (int Width, int Height) source = (0, 0);
        var (w, h) = (1920, 1080);
        if (o.Background is KaraokeBackground.Source or KaraokeBackground.Video)
        {
            var info = await probe.ProbeAsync(visual!, ct);
            if (info.Video is null) throw new InvalidDataException("File nền không có hình.");
            source = info.DisplaySize();
            (w, h) = Fit(source);
        }

        var plan = ExportPlan.Resolve(o.Export, source, Fps);
        if (plan is not null) (w, h) = (plan.Width, plan.Height);

        var layout = new KaraokeLayout(w, h, o.FontName ?? KaraokeService.DefaultFont(language), (int)Math.Round(Math.Min(w, h) / 15.0),
            o.TextColor, o.SungColor, spaced, title);
        await KaraokeAssBuilder.WriteFileAsync(Io.Work(c, AssName), cues, layout, ct);

        var dir = Io.OutputDir(c);
        var name = Io.Name(c);
        var ass = Io.OverwritablePath(dir, name + "_karaoke.ass");
        File.Copy(Io.Work(c, AssName), ass, overwrite: true);
        var lrc = Io.OverwritablePath(dir, name + "_karaoke.lrc");
        await File.WriteAllTextAsync(lrc, LrcWriter.Write(cues, spaced, title, language), new UTF8Encoding(false), ct);
        // Nhạc không lời xuất ra phải trùng tiếng trong video: cùng đổi tone/tốc độ và chuẩn hoá loudness.
        var beat = Io.OverwritablePath(dir, name + "_beat.wav");
        await ffmpeg.RunAsync(new FfmpegJob(["-i", background, "-map", "0:a:0", "-af", Shift(o) + "," + Loudness, "-ar", "48000", "-ac", "2",
            "-c:a", "pcm_s16le", "-rf64", "auto"], beat, TimeSpan.FromSeconds(duration), Label: "Xuất nhạc không lời"), null, ct);

        var video = Io.OverwritablePath(dir, name + "_karaoke.mp4");
        var encoder = await encoders.SelectAsync(resources.Plan.Encoder, ct);
        await ffmpeg.RunAsync(new FfmpegJob(Args(o, visual, vocals is null ? beat : background, vocals, w, h, duration, tempo, encoder, plan, source), video,
            TimeSpan.FromSeconds(duration), c.WorkFolder, "Dựng video karaoke"), c.Progress, ct);

        foreach (var file in new[] { video, beat, ass, lrc }) await outputs.RegisterOutputAsync(file, "karaoke", ct);
        return Io.Out([("video", video), ("outputAudio", beat), ("assFile", ass), ("lrcFile", lrc),
            .. await Io.ExportWarningsAsync(c, probe, o.Export, video, source.Width > 0 ? visual : null, ct)], video, beat, ass, lrc);
    }

    // Nhạc nền đầu ra khoảng -14 LUFS (mức các nền tảng video chuẩn hoá về), true peak -1,5 dB.
    private const string Loudness = "loudnorm=I=-14:TP=-1.5:LRA=11";

    /// <summary>rubberband đổi tone không đổi tốc độ và ngược lại; mặc định thì để nguyên.</summary>
    private static string Shift(KaraokeRenderOptions o) => o.PitchSemitones == 0 && o.TempoPercent == 100 ? "anull"
        : string.Create(CultureInfo.InvariantCulture, $"rubberband=pitch={Math.Pow(2, o.PitchSemitones / 12.0):0.######}:tempo={o.TempoPercent / 100.0:0.###}");

    /// <summary>Cộng lệch thủ công (trên thời gian gốc) rồi chia theo tempo; mốc không âm.</summary>
    private static IReadOnlyList<SubtitleCue> Scale(IReadOnlyList<SubtitleCue> cues, double tempo, double offset)
    {
        if (tempo == 1 && offset == 0) return cues;
        TimeSpan T(TimeSpan t) => TimeSpan.FromSeconds(Math.Max(0, t.TotalSeconds + offset) / tempo);
        return [.. cues.Select(c => c with
        {
            Start = T(c.Start), End = T(c.End), Words = c.Words?.Select(w => w with { Start = T(w.Start), End = T(w.End) }).ToList()
        })];
    }

    /// <param name="audio">Không trộn giọng gốc: nhạc không lời đã xử lý xong (dùng thẳng). Có trộn: nền gốc, xử lý cùng track giọng trong graph.</param>
    private static List<string> Args(KaraokeRenderOptions o, string? visual, string audio, string? vocals, int w, int h, double duration, double tempo,
        EncoderProfile encoder, ExportPlan? plan, (int Width, int Height) source)
    {
        var fps = Fps.ToString(CultureInfo.InvariantCulture);
        var args = new List<string>();
        switch (o.Background)
        {
            case KaraokeBackground.Source: args.AddRange(["-i", visual!]); break;
            // Video nền ngắn hơn bài thì lặp lại, dài hơn thì -t cắt theo độ dài bài.
            case KaraokeBackground.Video: args.AddRange(["-stream_loop", "-1", "-i", visual!]); break;
            case KaraokeBackground.Image: args.AddRange(["-loop", "1", "-framerate", fps, "-i", visual!]); break;
            default: args.AddRange(["-f", "lavfi", "-i", $"color=c=0x{Hex(o.BackgroundColor)}:s={w}x{h}:r={fps}"]); break;
        }

        args.AddRange(["-i", audio]);
        if (vocals is not null) args.AddRange(["-i", vocals]);
        var frames = (long)Math.Ceiling(duration * Fps);
        // Hình của chính video bài hát phải chạy cùng tốc độ với nhạc đã đổi tempo.
        var speed = o.Background == KaraokeBackground.Source && tempo != 1
            ? string.Create(CultureInfo.InvariantCulture, $"setpts=PTS/{tempo:0.###},") : "";
        var fit = o.Background switch
        {
            KaraokeBackground.Image => $"scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1"
                                       + (o.Zoom ? $",zoompan=z='1+0.06*on/{frames}':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s={w}x{h}:fps={fps}" : ""),
            KaraokeBackground.Color => "setsar=1",
            _ => $"{speed}scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps}"
        };
        var graph = $"[0:v]{fit},ass=filename={AssName}[v]";
        if (plan is not null && o.Background != KaraokeBackground.Color)
        {
            // Khớp khung theo preset (nền mờ cần nguồn hai lần) rồi mới zoom/ép fps và vẽ lời.
            var after = o.Background != KaraokeBackground.Image ? $"fps={fps}"
                : o.Zoom ? $"zoompan=z='1+0.06*on/{frames}':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s={w}x{h}:fps={fps}" : "null";
            graph = $"[0:v]{(speed.Length > 0 ? speed.TrimEnd(',') : "null")}[pre];{plan.FitGraph("pre", "fit", source)};[fit]{after},ass=filename={AssName}[v]";
        }
        if (vocals is not null)
            graph += $";[1:a]{Shift(o)}[b];[2:a]{Shift(o)},volume={o.VocalVolume.ToString("0.###", CultureInfo.InvariantCulture)}[g];"
                     + $"[b][g]amix=inputs=2:normalize=0:duration=first,{Loudness}[a]";
        args.AddRange(["-filter_complex", graph, "-map", "[v]", "-map", vocals is null ? "1:a:0" : "[a]"]);
        args.AddRange(plan?.VideoArgs(encoder, "veryfast") ?? encoder.VideoArgs("veryfast", null, 20));
        args.AddRange(["-r", fps, "-c:a", "aac", "-b:a", $"{plan?.AudioKbps ?? 192}k", "-ar", "48000", "-t", duration.ToString("0.###", CultureInfo.InvariantCulture),
            "-movflags", "+faststart"]);
        return args;
    }

    /// <summary>Cạnh ngắn tối đa 1080 px (đủ nét cho chữ, dựng nhanh), giữ tỉ lệ, kích thước chẵn cho yuv420p.</summary>
    private static (int W, int H) Fit((int Width, int Height) size)
    {
        if (size.Width <= 0 || size.Height <= 0) return (1920, 1080);
        var scale = Math.Min(1, 1080.0 / Math.Min(size.Width, size.Height));
        return ((int)Math.Round(size.Width * scale / 2) * 2, (int)Math.Round(size.Height * scale / 2) * 2);
    }

    private static string Hex(string? color)
    {
        var h = (color ?? "").Trim().TrimStart('#');
        return h.Length == 6 && int.TryParse(h, NumberStyles.HexNumber, CultureInfo.InvariantCulture, out _) ? h.ToUpperInvariant() : "101828";
    }
}
