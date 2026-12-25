using System.Text;
using SuperMOOO.AI.Catalog;
using SuperMOOO.AI.Keys;
using SuperMOOO.AI.Tts;
using SuperMOOO.Media.Audio;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Media.Subtitles;
using SuperMOOO.Workflows.Music;
using SuperMOOO.Workflows.Subtitles;
using SuperMOOO.Workflows.TtsStudio;

namespace SuperMOOO.Workflows.Audiobook;

/// <summary>
/// Pha 2 sách nói: mỗi chương thành một WAV đã chuẩn hoá (audio gốc hoặc TTS theo khối), ghép kèm khoảng nghỉ, trộn nhạc nền,
/// rồi xuất M4B/MP3 có chương, MP4 (hình dựng theo chương, ghép bằng stream copy) và mốc chương/SRT. WAV/hình trung gian cache theo băm.
/// </summary>
[Service]
public sealed class AudiobookRenderer(TtsService tts, VoiceSpeed voiceSpeed, DubTrackAssembler assembler, FfmpegRunner ffmpeg,
    IMediaProbe probe, IRuntimeResources resources, EncoderDetector encoders, AudiobookTranscriber transcriber, IOutputRegistry outputs)
{
    // Như assemble_dub: khoảng nghỉ tối thiểu giữa hai khối cùng đoạn / giữa hai đoạn.
    private const double BlockGap = 0.5, ParagraphGap = 0.7;
    private const string CleanFilter = "afftdn=nf=-25,deesser";

    private sealed record Part(AudiobookChapter Chapter, string Audio, double Seconds, IReadOnlyList<SubtitleEntry> Cues);

    public async Task RenderAsync(AudiobookProject project, string projectPath, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        AudiobookStore.Validate(project);
        var o = project.Options;
        var chapters = project.Chapters;
        if (chapters.Count == 0) throw new InvalidOperationException("Sách nói chưa có chương.");
        if (!o.ExportVideo && !o.ExportM4b && !o.ExportMp3) throw new ArgumentException("Chọn ít nhất một định dạng xuất: MP4, M4B hoặc MP3.");
        var folder = Path.Combine(AudiobookStore.Assets(projectPath, project), "render");
        Directory.CreateDirectory(folder);
        var language = ReadingLanguage(o);
        if (chapters.Any(c => NeedsTts(c, o)))
        {
            if (string.IsNullOrWhiteSpace(o.VoiceId)) throw new ArgumentException("Chọn giọng đọc.");
            progress?.Report(new ProgressInfo(0, "Nạp giọng đọc…"));
            // Model được định tuyến một lần lúc nạp đầu job; cả sách đọc cùng model.
            await tts.WarmAsync(o.VoiceId, language, ct);
        }

        var parts = new List<Part>();
        for (var i = 0; i < chapters.Count; i++)
        {
            var stage = Stage(progress, 0.6 * i / chapters.Count, 0.6 / chapters.Count);
            var part = NeedsTts(chapters[i], o) ? await SpeakAsync(chapters[i], o, language, folder, stage, ct) : await KeepAsync(chapters[i], o, folder, stage, ct);
            chapters[i].DurationSeconds = Math.Round(part.Seconds, 3);
            parts.Add(part);
            await AudiobookStore.SaveAsync(project, projectPath, ct);
        }

        // Ghép chương + khoảng nghỉ bằng concat copy: mọi phần đã cùng PCM 48 kHz stereo.
        var gap = parts.Count > 1 ? o.ChapterGapSeconds : 0;
        string? silence = null;
        if (gap > 0)
        {
            silence = Path.Combine(folder, MusicProjectStore.Hash(new { version = 1, gap }) + "_gap.wav");
            await CachedRunAsync(new FfmpegJob(["-f", "lavfi", "-i", $"anullsrc=r={AudioMixer.SampleRate}:cl=stereo", "-t", Fmt.N(gap, 3), "-c:a", "pcm_s16le"],
                silence, Label: "Khoảng nghỉ giữa chương"), null, ct);
        }
        var pieces = new List<string>();
        var starts = new List<double>();
        var cursor = 0.0;
        for (var i = 0; i < parts.Count; i++)
        {
            starts.Add(cursor);
            pieces.Add(parts[i].Audio);
            cursor += parts[i].Seconds;
            if (silence is not null && i + 1 < parts.Count) { pieces.Add(silence); cursor += gap; }
        }
        var book = pieces.Count == 1 ? pieces[0] : Path.Combine(folder, MusicProjectStore.Hash(new { version = 1, pieces = pieces.Select(Path.GetFileName).ToArray() }) + "_book.wav");
        if (pieces.Count > 1)
            await CachedRunAsync(new FfmpegJob(["-f", "concat", "-safe", "0", "-i", await ConcatListAsync(folder, pieces, ct), "-map", "0:a:0", "-c:a", "copy", "-rf64", "auto"],
                book, TimeSpan.FromSeconds(cursor), Label: "Ghép các chương"), Stage(progress, 0.6, 0.05), ct);
        var total = await SecondsAsync(book, ct);

        var final = book;
        if (!string.IsNullOrWhiteSpace(o.BgmPath))
        {
            if (!File.Exists(o.BgmPath)) throw new FileNotFoundException("Không tìm thấy file nhạc nền.", o.BgmPath);
            var key = MusicProjectStore.Hash(new { version = 1, book = Path.GetFileName(book), bgm = AudiobookStore.Stamp(o.BgmPath), o.BgmVolume, o.Loudness });
            final = Path.Combine(folder, key + "_final.wav");
            if (!File.Exists(final))
            {
                var mixed = Path.Combine(folder, key + "_mix.wav");
                // Giọng là khoá ducking: nhạc nền tự hạ khi có lời, lặp đến hết sách.
                var graph = AudioMixer.BuildGraph([new MixInput("0:a", MixRole.Voice), new MixInput("1:a", MixRole.Bgm, o.BgmVolume)], TimeSpan.FromSeconds(total), true);
                await CachedRunAsync(new FfmpegJob(["-i", book, "-stream_loop", "-1", "-i", o.BgmPath, "-filter_complex", graph.Filter, "-map", $"[{graph.OutputLabel}]",
                    "-t", Fmt.N(total, 3), "-c:a", "pcm_s16le", "-ar", "48000", "-rf64", "auto"], mixed, TimeSpan.FromSeconds(total), Label: "Trộn nhạc nền"),
                    Stage(progress, 0.65, 0.04), ct);
                await NormalizeAsync(["-i", mixed], null, total, null, o.Loudness, final, "cả sách", Stage(progress, 0.69, 0.04), ct);
                try { File.Delete(mixed); } catch (IOException) { /* file trung gian, dọn lần sau */ }
            }
        }

        var marks = o.MergeChapters
            ? [new MusicChapter(project.Id, project.Title, 0, total)]
            : parts.Select((p, i) => new MusicChapter(p.Chapter.Id, p.Chapter.Title, starts[i], (i + 1 < parts.Count ? starts[i + 1] : total) - starts[i])).ToList();
        var metadata = Path.Combine(folder, Guid.NewGuid().ToString("N") + ".ffmeta");
        await File.WriteAllTextAsync(metadata, FfMetadata(project, marks, total), new UTF8Encoding(false), ct);

        var outDir = string.IsNullOrWhiteSpace(project.OutputFolder)
            ? Path.Combine(Path.GetDirectoryName(Path.GetFullPath(projectPath))!, AudiobookStore.SafeName(project.Title) + "_xuat")
            : project.OutputFolder;
        Directory.CreateDirectory(outDir);
        var stem = Path.Combine(outDir, AudiobookStore.SafeName(project.Title));
        try
        {
            project.OutputM4bPath = project.OutputMp3Path = project.OutputVideoPath = project.ChaptersPath = project.SubtitlePath = null;
            if (o.ExportM4b)
            {
                project.OutputM4bPath = stem + ".m4b";
                await ffmpeg.RunAsync(new FfmpegJob(["-i", final, "-f", "ffmetadata", "-i", metadata, "-map", "0:a:0", "-map_metadata", "1", "-map_chapters", "1",
                    "-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart", "-f", "ipod"], project.OutputM4bPath, TimeSpan.FromSeconds(total), Label: "Xuất M4B"),
                    Stage(progress, 0.73, 0.03), ct);
            }
            if (o.ExportMp3)
            {
                project.OutputMp3Path = stem + ".mp3";
                await ffmpeg.RunAsync(new FfmpegJob(["-i", final, "-f", "ffmetadata", "-i", metadata, "-map", "0:a:0", "-map_metadata", "1", "-map_chapters", "1",
                    "-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "3"], project.OutputMp3Path, TimeSpan.FromSeconds(total), Label: "Xuất MP3"),
                    Stage(progress, 0.76, 0.03), ct);
            }

            var cues = parts.SelectMany((p, i) => p.Cues.Where(c => c.Start < p.Seconds)
                .Select(c => c with { Start = Math.Round(c.Start + starts[i], 3), End = Math.Round(Math.Min(c.End, p.Seconds) + starts[i], 3), Words = null })).ToList();
            if (o.ExportVideo)
            {
                var encoder = await encoders.SelectAsync(resources.Plan.Encoder, ct);
                var fps = Fps(o);
                var clips = new List<string>();
                for (var i = 0; i < parts.Count; i++)
                {
                    var first = (long)Math.Round(starts[i] * fps);
                    var end = i == parts.Count - 1 ? (long)Math.Ceiling(total * fps) : (long)Math.Round(starts[i + 1] * fps);
                    clips.Add(await RenderClipAsync(project, i, parts[i], first / (double)fps, Math.Max(1, end - first), fps, final, encoder, folder,
                        Stage(progress, 0.79 + 0.17 * i / parts.Count, 0.17 / parts.Count), ct));
                }
                project.OutputVideoPath = stem + ".mp4";
                // Ghép hình qua concat demuxer thẳng vào lệnh mux: không tạo thêm một bản video câm dài cả sách.
                await ffmpeg.RunAsync(new FfmpegJob(["-f", "concat", "-safe", "0", "-i", await ConcatListAsync(folder, clips, ct), "-i", final, "-f", "ffmetadata", "-i", metadata,
                    "-map", "0:v:0", "-map", "1:a:0", "-map_metadata", "2", "-map_chapters", "2", "-c:v", "copy", "-c:a", "aac",
                    "-b:a", $"{ExportPlan.Resolve(o.Export, (0, 0), fps)?.AudioKbps ?? 160}k",
                    "-t", Fmt.N(total, 3), "-movflags", "+faststart"], project.OutputVideoPath, TimeSpan.FromSeconds(total), Label: "Xuất video sách nói"),
                    Stage(progress, 0.96, 0.03), ct);
            }
            if (o.ExportChapterList)
            {
                project.ChaptersPath = stem + "_moc_chuong.txt";
                await File.WriteAllLinesAsync(project.ChaptersPath, marks.Select(MusicRenderer.ChapterLine), Encoding.UTF8, ct);
            }
            if (o.Subtitles && cues.Count > 0)
            {
                project.SubtitlePath = stem + ".srt";
                await SubtitleEntries.ToDocument(cues).SaveAsync(project.SubtitlePath, new SrtFormat(), ct);
            }
        }
        finally
        {
            try { File.Delete(metadata); } catch (IOException) { /* file tạm */ }
        }

        foreach (var file in new[] { project.OutputVideoPath, project.OutputM4bPath, project.OutputMp3Path, project.ChaptersPath, project.SubtitlePath })
            if (file is not null) await outputs.RegisterOutputAsync(file, "audiobook", ct);
        await AudiobookStore.SaveAsync(project, projectPath, ct);
        var cleaned = o.AutoCleanTemp ? AudiobookStore.CleanTemp(folder, project) : default;
        progress?.Report(new ProgressInfo(1, $"Đã xuất sách nói vào {outDir}" + (cleaned.Files > 0 ? $"; đã dọn {cleaned.Files} file tạm ({cleaned.Bytes / 1048576.0:0.#} MB)" : "")));
    }

    internal static bool NeedsTts(AudiobookChapter chapter, AudiobookOptions o) => o.Mode != AudiobookModes.Keep || chapter.IsText;

    private static string? ReadingLanguage(AudiobookOptions o)
    {
        var code = LanguageCatalog.LocaleCode(o.Mode == AudiobookModes.Keep ? o.SourceLanguage : o.TargetLanguage);
        if (code != "auto") return code;
        if (o.Mode != AudiobookModes.Keep) throw new ArgumentException("Chọn ngôn ngữ đích.");
        return null;
    }

    private async Task<Part> KeepAsync(AudiobookChapter chapter, AudiobookOptions o, string folder, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var source = chapter.SourcePath;
        if (string.IsNullOrWhiteSpace(source) || !File.Exists(source)) throw new FileNotFoundException($"Chương \"{chapter.Title}\" thiếu file nguồn.", source);
        var info = await probe.ProbeAsync(source, ct);
        if (info.Audio is null) throw new InvalidDataException($"File của chương \"{chapter.Title}\" không có tiếng.");
        var seconds = Math.Min(chapter.ClipEnd ?? double.MaxValue, info.Duration.TotalSeconds) - (chapter.ClipStart ?? 0);
        if (!double.IsFinite(seconds) || seconds <= 0.1) throw new InvalidDataException($"Đoạn của chương \"{chapter.Title}\" nằm ngoài thời lượng file.");
        var key = MusicProjectStore.Hash(new { version = 1, stamp = AudiobookStore.Stamp(source), chapter.ClipStart, chapter.ClipEnd, o.Loudness, o.CleanVoice });
        var audio = Path.Combine(folder, key + "_keep.wav");
        if (!o.ReuseCache || !File.Exists(audio))
            await NormalizeAsync([.. AudiobookStore.ClipArgs(chapter), "-i", source], o.CleanVoice ? CleanFilter : null, seconds, 0.3, o.Loudness, audio,
                chapter.Title, Stage(progress, 0, o.Subtitles ? 0.6 : 1), ct);
        IReadOnlyList<SubtitleEntry> cues = [];
        if (o.Subtitles)
        {
            progress?.Report(new ProgressInfo(0.6, "Nhận diện lời làm phụ đề: " + chapter.Title));
            cues = await transcriber.TranscribeAsync(chapter, LanguageCatalog.LocaleCode(o.SourceLanguage).Split('-')[0], o.ReuseCache, Stage(progress, 0.6, 0.4), ct);
        }
        return new Part(chapter, audio, await SecondsAsync(audio, ct), cues);
    }

    private async Task<Part> SpeakAsync(AudiobookChapter chapter, AudiobookOptions o, string? language, string folder, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var text = (o.Mode == AudiobookModes.Keep && chapter.Text.Trim().Length == 0 ? chapter.SourceText : chapter.Text).Trim();
        if (text.Length == 0) throw new InvalidOperationException($"Chương \"{chapter.Title}\" chưa có lời đọc. Bấm Chuẩn bị lời hoặc nhập lời cho chương.");
        if (language is not null && !LanguageCatalog.ScriptMatches(text, language))
            throw new InvalidOperationException($"Lời chương \"{chapter.Title}\" không phải {LanguageCatalog.TextLanguage(language)}. Sửa lời hoặc chạy lại Chuẩn bị lời.");
        var key = MusicProjectStore.Hash(new { version = 1, text, o.VoiceId, language, o.Speed, o.Loudness });
        var audio = Path.Combine(folder, key + "_voice.wav");
        var cuesFile = Path.Combine(folder, key + "_cues.json");
        if (o.ReuseCache && File.Exists(audio) && File.Exists(cuesFile))
            return new Part(chapter, audio, await SecondsAsync(audio, ct), await SubtitleEntries.ReadAsync(cuesFile, ct));

        var blocks = SubtitleTimingGenerator.SplitSpeech(text);
        var dir = Path.Combine(folder, key);
        Directory.CreateDirectory(dir);
        var files = new List<string>();
        for (var n = 0; n < blocks.Count; n++)
        {
            ct.ThrowIfCancellationRequested();
            try { files.Add(await SynthesizeAsync(blocks[n].Text, o, language, Path.Combine(dir, $"b_{n + 1:00000}.wav"), ct)); }
            catch (Exception e) when (e is not OperationCanceledException and not ArgumentException)
            {
                throw new InvalidOperationException($"Lỗi đọc chương \"{chapter.Title}\" khối {n + 1}/{blocks.Count}: {e.Message}", e);
            }
            progress?.Report(new ProgressInfo(0.85 * (n + 1) / blocks.Count, $"{chapter.Title}: khối {n + 1}/{blocks.Count}"));
        }

        // Ghép như assemble_dub: nghỉ là mức tối thiểu, đo khoảng lặng model để sẵn ở hai đầu khối rồi chỉ đệm phần thiếu.
        var edges = files.Select(f => WavFile.EdgeSilence(f)).ToList();
        var segments = new List<DubSegment>();
        var cues = new List<SubtitleEntry>();
        var cursor = 0.0;
        for (var n = 0; n < files.Count; n++)
        {
            var seconds = WavFile.DescribeFile(files[n]).Duration.TotalSeconds;
            segments.Add(new DubSegment(files[n], TimeSpan.FromSeconds(cursor)));
            var lines = SubtitleTimingGenerator.Split(SpeechTags.Strip(blocks[n].Text));
            var chars = Math.Max(1, lines.Sum(l => l.Length));
            var (lead, tail) = edges[n];
            var spoken = Math.Max(0.1, seconds - lead.TotalSeconds - tail.TotalSeconds);
            var at = cursor + (spoken > 0.1 ? lead.TotalSeconds : 0);
            foreach (var line in lines)
            {
                var next = at + spoken * line.Length / chars;
                cues.Add(new SubtitleEntry(Math.Round(at, 3), Math.Round(next, 3), line));
                at = next;
            }
            cursor += seconds;
            if (n + 1 < files.Count)
                cursor += Math.Max(0, (blocks[n].PauseAfter ?? (blocks[n].EndsParagraph ? ParagraphGap : BlockGap)) - tail.TotalSeconds - edges[n + 1].Lead.TotalSeconds);
        }
        var raw = Path.Combine(dir, "raw.wav");
        await assembler.AssembleAsync(segments, TimeSpan.FromSeconds(cursor), raw, AudioMixer.SampleRate, null, ct);
        await NormalizeAsync(["-i", raw], null, cursor, 0.02, o.Loudness, audio, chapter.Title, Stage(progress, 0.85, 0.15), ct);
        await SubtitleEntries.WriteAsync(cuesFile, cues, ct);
        try { Directory.Delete(dir, true); } catch (IOException) { /* TtsService vẫn cache từng khối, thư mục này chỉ là bản sao */ }
        return new Part(chapter, audio, await SecondsAsync(audio, ct), cues);
    }

    private async Task<string> SynthesizeAsync(string text, AudiobookOptions o, string? language, string path, CancellationToken ct)
    {
        for (var attempt = 0; ; attempt++)
        {
            try { return await voiceSpeed.SynthesizeAsync(new TtsRequest(text, o.VoiceId, path, language), o.Speed, ct); }
            catch (Exception e) when (e is not OperationCanceledException and not ArgumentException && attempt < 2)
            {
                // 429: ApiKeyPool khoá key trong thời gian chờ, thử lại sớm chắc chắn lại lỗi.
                await Task.Delay(e is ProviderException { Kind: ProviderErrorKind.RateLimited }
                    ? ApiKeyPool.RateLimitCooldown + TimeSpan.FromSeconds(1) : TimeSpan.FromMilliseconds(500 * (attempt + 1)), ct);
            }
        }
    }

    /// <summary>
    /// loudnorm hai lượt: lượt 1 đo (print_format=json), lượt 2 áp measured_* với linear=true để cả file cùng một mức khuếch đại,
    /// không "bơm" to nhỏ theo đoạn như loudnorm một lượt. Đo hỏng (im lặng, -inf) thì lùi về một lượt. fadeIn null = không fade.
    /// </summary>
    private async Task NormalizeAsync(string[] input, string? pre, double seconds, double? fadeIn, string preset, string output, string label,
        IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var (lufs, peak) = AudiobookLoudness.Target(preset);
        var head = pre is null ? "" : pre + ",";
        var target = $"loudnorm=I={Fmt.N(lufs, 1)}:TP={Fmt.N(peak, 1)}:LRA=11";
        var measure = await ffmpeg.RunAsync(new FfmpegJob([.. input, "-map", "0:a:0", "-vn", "-af", head + target + ":print_format=json", "-f", "null", "-"], null,
            TimeSpan.FromSeconds(seconds), Label: "Đo âm lượng: " + label, LogLevel: "info"), Stage(progress, 0, 0.5), ct);
        var filter = Measured(measure.Log) is { } m
            ? $"{target}:measured_I={m[0]}:measured_TP={m[1]}:measured_LRA={m[2]}:measured_thresh={m[3]}:offset={m[4]}:linear=true"
            : target;
        if (fadeIn is { } fade)
        {
            var tail = Math.Min(0.3, seconds / 4);
            filter += $",afade=t=in:d={Fmt.N(Math.Min(fade, seconds / 4), 3)},afade=t=out:st={Fmt.N(Math.Max(0, seconds - tail), 3)}:d={Fmt.N(tail, 3)}";
        }
        await ffmpeg.RunAsync(new FfmpegJob([.. input, "-map", "0:a:0", "-vn", "-af", head + filter, "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le", "-rf64", "auto"],
            output, TimeSpan.FromSeconds(seconds), Label: "Chuẩn hoá âm lượng: " + label), Stage(progress, 0.5, 0.5), ct);
    }

    private static string[]? Measured(IReadOnlyList<string> log)
    {
        var start = -1;
        for (var i = log.Count - 1; i >= 0 && start < 0; i--) if (log[i].TrimStart().StartsWith('{')) start = i;
        if (start < 0) return null;
        var end = start;
        while (end < log.Count && !log[end].TrimEnd().EndsWith('}')) end++;
        if (end >= log.Count) return null;
        try
        {
            using var doc = JsonDocument.Parse(string.Join('\n', log.Skip(start).Take(end - start + 1)));
            var values = new[] { "input_i", "input_tp", "input_lra", "input_thresh", "target_offset" }
                .Select(k => doc.RootElement.TryGetProperty(k, out var e) && e.ValueKind == JsonValueKind.String ? e.GetString() : null).ToArray();
            return values.All(v => double.TryParse(v, NumberStyles.Float, CultureInfo.InvariantCulture, out var d) && double.IsFinite(d)) ? values.Select(v => v!).ToArray() : null;
        }
        catch (JsonException) { return null; }
    }

    // Ảnh/màu tĩnh không cần nhiều khung: 5 fps (x264 stillimage) đủ cho tiêu đề; phụ đề 10 fps; sóng âm/phổ, video nền 25 fps.
    private static int Fps(AudiobookOptions o) =>
        o.Background == AudiobookBackgrounds.Video || o.Visualizer != AudiobookVisualizers.None ? 25 : o.Subtitles ? 10 : 5;

    private async Task<string> RenderClipAsync(AudiobookProject project, int index, Part part, double offset, long frames, int fps, string audio,
        EncoderProfile encoder, string folder, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var o = project.Options;
        // fps nguồn ở đây là nhịp dựng (5/10/25 fps) nên preset giữ nguyên, không ép 30.
        var plan = ExportPlan.Resolve(o.Export, (0, 0), fps);
        var (w, h) = plan is null ? (o.Height * 16 / 9, o.Height) : (plan.Width, plan.Height);
        var image = File.Exists(part.Chapter.ImagePath) ? part.Chapter.ImagePath : o.Background == AudiobookBackgrounds.Image ? o.BackgroundPath : null;
        var video = image is null && o.Background == AudiobookBackgrounds.Video ? o.BackgroundPath : null;
        if (o.Background == AudiobookBackgrounds.Image && !File.Exists(image))
            throw new FileNotFoundException("Chọn ảnh nền cho sách (hoặc ảnh riêng cho chương) trước khi dựng video.", image);
        if (o.Background == AudiobookBackgrounds.Video && image is null && !File.Exists(video))
            throw new FileNotFoundException("Chọn video nền trước khi dựng video.", video);
        var title = !o.ShowChapterTitle || o.TitleSeconds <= 0 ? null : o.MergeChapters ? (index == 0 ? project.Title : null) : part.Chapter.Title;
        var cues = o.Subtitles ? part.Cues.Where(c => c.Start < part.Seconds).ToList() : [];
        var visual = o.Visualizer != AudiobookVisualizers.None;
        var key = MusicProjectStore.Hash(new
        {
            version = 1, encoder.Key, fps, frames, h, export = plan is null ? null : new { w, plan.Fit, plan.Quality, plan.Target.Id },
            background = image is not null ? AudiobookStore.Stamp(image) : video is not null ? AudiobookStore.Stamp(video) : o.BackgroundColor,
            title, o.TitleSeconds, cues = cues.Count == 0 ? null : MusicProjectStore.Hash(cues),
            visual = visual ? new { o.Visualizer, audio = Path.GetFileName(audio), offset } : null
        });
        var clip = Path.Combine(folder, key + "_visual.mp4");
        if (File.Exists(clip) && new FileInfo(clip).Length > 0) return clip;

        var rate = fps.ToString(CultureInfo.InvariantCulture);
        var args = new List<string>();
        if (image is not null) args.AddRange(["-loop", "1", "-framerate", rate, "-i", image]);
        else if (video is not null) args.AddRange(["-stream_loop", "-1", "-i", video]);
        else args.AddRange(["-f", "lavfi", "-i", $"color=c=0x{o.BackgroundColor[1..]}:s={w}x{h}:r={rate}"]);
        if (visual) args.AddRange(["-ss", Fmt.N(offset, 3), "-i", audio]);
        var filters = new StringBuilder(plan is null || (image is null && video is null)
            ? $"[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1,fps={rate},format=yuv420p[bg]"
            : $"{plan.FitGraph("0:v", "fit", (0, 0))};[fit]fps={rate},format=yuv420p[bg]");
        var last = "bg";
        if (o.Visualizer == AudiobookVisualizers.Waves)
            filters.Append($";[1:a]aformat=channel_layouts=mono,showwaves=s={w - 80}x{h / 7}:mode=cline:rate={rate}:colors=white@0.8[vis]");
        else if (o.Visualizer == AudiobookVisualizers.Spectrum)
            // showcqt tốn CPU theo độ phân giải: vẽ nhỏ 640x160 rồi phóng lên; nền đen của phổ bỏ bằng colorkey để thấy ảnh nền.
            filters.Append($";[1:a]showcqt=s=640x160:fps={rate}:sono_h=0:axis=0,format=rgba,colorkey=0x000000:0.12:0.08,scale={w - 80}:{h / 6}[vis]");
        if (visual) { filters.Append(";[bg][vis]overlay=x=40:y=H-h-40:eof_action=pass[ov]"); last = "ov"; }
        var chain = new List<string>();
        if (title is not null)
        {
            var textFile = MusicProjectStore.Hash(title) + ".txt";
            await File.WriteAllTextAsync(Path.Combine(folder, textFile), MusicRenderer.WrapTitle(title), new UTF8Encoding(false), ct);
            chain.Add($"drawtext=fontfile='{MusicRenderer.FilterPath(Font(title).File)}':textfile='{textFile}':expansion=none:fontsize={h / 18}:fontcolor=white:" +
                $"x=(w-text_w)/2:y=(h-text_h)/2:box=1:boxcolor=black@0.55:boxborderw={h / 50}:enable='lt(t,{Fmt.N(o.TitleSeconds, 2)})'");
        }
        if (cues.Count > 0)
        {
            var ass = key + ".ass";
            var style = new SubtitleStyle(FontName: Font(string.Concat(cues.Take(30).Select(c => c.Text))).Family, FontSize: h / 20, Outline: 3,
                Bold: true, PositionY: visual ? 74 : 88);
            await AssWriter.WriteFileAsync(Path.Combine(folder, ass), SubtitleEntries.ToDocument(cues), style, new AssOptions(w, h, "Output"), ct);
            chain.Add("ass=filename=" + ass);
        }
        filters.Append($";[{last}]{(chain.Count == 0 ? "null" : string.Join(',', chain))}[v]");
        args.AddRange(["-filter_complex", filters.ToString(), "-map", "[v]", "-frames:v", frames.ToString(CultureInfo.InvariantCulture), "-an", "-r", rate]);
        args.AddRange(plan?.VideoArgs(encoder, "veryfast") ?? encoder.VideoArgs("veryfast", null, 23));
        if (encoder == EncoderProfile.X264 && video is null && !visual) args.AddRange(["-tune", "stillimage"]);
        if (plan is null) args.AddRange(["-g", (fps * 10).ToString(CultureInfo.InvariantCulture)]);
        await ffmpeg.RunAsync(new FfmpegJob(args, clip, TimeSpan.FromSeconds(frames / (double)fps), folder, "Dựng hình: " + part.Chapter.Title), progress, ct);
        return clip;
    }

    /// <summary>Font Windows theo chữ viết: Segoe UI không có Hangul/Kana/Hán/Thái/Khmer nên tiêu đề/phụ đề các ngôn ngữ này sẽ ra ô vuông.</summary>
    private static (string File, string Family) Font(string text)
    {
        var (file, family) = text.Any(c => c is >= '가' and <= '힯' or >= 'ᄀ' and <= 'ᇿ') ? ("malgun.ttf", "Malgun Gothic")
            : text.Any(c => c is >= '぀' and <= 'ヿ') ? ("YuGothM.ttc", "Yu Gothic")
            : text.Any(c => c is >= '一' and <= '鿿') ? ("msyh.ttc", "Microsoft YaHei")
            : text.Any(c => c is >= '฀' and <= '๿') ? ("LeelawUI.ttf", "Leelawadee UI")
            : text.Any(c => c is >= 'ក' and <= '៿') ? ("KhmerUI.ttf", "Khmer UI")
            : text.Any(c => c is >= 'ऀ' and <= '෿') ? ("Nirmala.ttf", "Nirmala UI")
            : ("segoeui.ttf", "Segoe UI");
        var fonts = Environment.GetFolderPath(Environment.SpecialFolder.Fonts);
        if (File.Exists(Path.Combine(fonts, file))) return (Path.Combine(fonts, file), family);
        var fallback = Path.Combine(fonts, "segoeui.ttf");
        if (!File.Exists(fallback)) throw new FileNotFoundException("Không tìm thấy font Segoe UI để vẽ chữ.", fallback);
        return (fallback, "Segoe UI");
    }

    private static string FfMetadata(AudiobookProject project, IReadOnlyList<MusicChapter> marks, double total)
    {
        static string Escape(string value) => value.Replace("\\", "\\\\").Replace("=", "\\=").Replace(";", "\\;").Replace("#", "\\#")
            .Replace("\r", " ").Replace("\n", " ");
        var text = new StringBuilder(";FFMETADATA1\n");
        text.Append("title=").Append(Escape(project.Title)).Append('\n').Append("album=").Append(Escape(project.Title)).Append('\n').Append("genre=Audiobook\n");
        if (!string.IsNullOrWhiteSpace(project.Author))
            text.Append("artist=").Append(Escape(project.Author)).Append('\n').Append("album_artist=").Append(Escape(project.Author)).Append('\n');
        foreach (var mark in marks)
        {
            var start = (long)Math.Round(mark.StartSeconds * 1000);
            var end = (long)Math.Round(Math.Min(total, mark.StartSeconds + mark.DurationSeconds) * 1000);
            text.Append("[CHAPTER]\nTIMEBASE=1/1000\n").Append("START=").Append(start).Append('\n').Append("END=").Append(Math.Max(start + 1, end)).Append('\n')
                .Append("title=").Append(Escape(mark.Title)).Append('\n');
        }
        return text.ToString();
    }

    private async Task<double> SecondsAsync(string path, CancellationToken ct) => (await probe.ProbeAsync(path, ct)).Duration.TotalSeconds;

    private async Task CachedRunAsync(FfmpegJob job, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        ct.ThrowIfCancellationRequested();
        if (job.Output is not null && File.Exists(job.Output) && new FileInfo(job.Output).Length > 0) return;
        await ffmpeg.RunAsync(job, progress, ct);
    }

    private static async Task<string> ConcatListAsync(string folder, IReadOnlyList<string> files, CancellationToken ct)
    {
        var path = Path.Combine(folder, MusicProjectStore.Hash(files.Select(Path.GetFileName).ToArray()) + ".concat");
        // Chỉ tham chiếu basename của file băm do workflow tạo trong cùng thư mục.
        await File.WriteAllLinesAsync(path, files.Select(f => "file '" + Path.GetFileName(f) + "'"), new UTF8Encoding(false), ct);
        return path;
    }

    private static IProgress<ProgressInfo>? Stage(IProgress<ProgressInfo>? progress, double from, double span) =>
        progress is null ? null : new StageProgress(progress, from, span);

    private sealed class StageProgress(IProgress<ProgressInfo> progress, double from, double span) : IProgress<ProgressInfo>
    {
        public void Report(ProgressInfo value) => progress.Report(new ProgressInfo(from + span * Math.Clamp(value.Fraction, 0, 1), value.Message));
    }
}
