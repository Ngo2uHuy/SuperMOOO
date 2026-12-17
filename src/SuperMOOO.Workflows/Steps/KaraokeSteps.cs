using System.ComponentModel.DataAnnotations;
using System.Text;
using SuperMOOO.AI.Asr;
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
}

/// <summary>Nhận diện lời trên track giọng đã tách (nhạc nền làm Whisper đoán sai), rồi khớp với lời dán nếu có (state "karaokeLines").</summary>
public sealed class KaraokeLyricsStep(AsrService asr) : PipelineStep<KaraokeLyricsOptions>
{
    // Whisper chỉ giữ ~223 token prompt. Vài dòng đầu lời đủ gợi đúng chữ viết (vd. phồn thể) và chính tả; chữ viết liền tốn nhiều token/ký tự hơn.
    private const int PromptChars = 300, UnspacedPromptChars = 90;

    public override string Kind => "karaoke_lyrics";

    protected override async Task<StepOutput> RunAsync(StepContext c, KaraokeLyricsOptions o, CancellationToken ct)
    {
        var lyrics = KaraokeService.SplitLyrics(o.Lyrics);
        var language = o.Language is { Length: > 0 } l && l != "auto" ? l : null;
        var transcript = await asr.TranscribeAsync(new AsrRequest(Io.State(c, "vocalsAudio"), language is null ? null : LyricAligner.Primary(language), o.Model,
            WordTimestamps: true, VadFilter: true, Prompt: Prompt(lyrics, language)), c.Progress, ct);
        var resolved = language ?? (string.IsNullOrWhiteSpace(transcript.Language) ? "en" : transcript.Language);

        var result = LyricAligner.Build(transcript, lyrics, resolved);
        if (result.Lines.Count == 0)
            throw new InvalidOperationException("Không nhận diện được lời hát trong bài này. Hãy dán lời bài hát để khớp.");
        var file = Io.Work(c, "karaoke_lines.json");
        await SubtitleEntries.WriteAsync(file, SubtitleEntries.FromDocument(new SubtitleDocument(result.Lines)), ct);

        var values = new List<(string, string)> { ("karaokeLines", file), ("lyricsLanguage", resolved) };
        if (lyrics.Count > 0 && result.MatchedRatio < 0.3)
            values.Add(("warnings", Io.Warnings(c, [$"Lời dán chỉ khớp {result.MatchedRatio:P0} với giọng hát: nhiều câu là mốc ước lượng. Kiểm tra lại lời hoặc ngôn ngữ đã chọn."])));
        return Io.Out(values, file);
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
        var cues = Scale(SubtitleEntries.ToDocument(await SubtitleEntries.ReadAsync(Io.State(c, "karaokeLines"), ct), useTranslation: false).Cues, tempo);

        var visual = o.Background == KaraokeBackground.Source ? Io.Source(c) : o.BackgroundPath;
        if (o.Background == KaraokeBackground.Source && Io.StateOrNull(c, "hasVideo") != "True")
            throw new InvalidOperationException("Bài hát là file âm thanh, không có hình: chọn video khác, ảnh hoặc màu làm nền.");
        if (o.Background is KaraokeBackground.Video or KaraokeBackground.Image && (visual is null || !File.Exists(visual)))
            throw new FileNotFoundException("Không tìm thấy file nền.", visual);
        var (w, h) = (1920, 1080);
        if (o.Background is KaraokeBackground.Source or KaraokeBackground.Video)
        {
            var info = await probe.ProbeAsync(visual!, ct);
            if (info.Video is null) throw new InvalidDataException("File nền không có hình.");
            (w, h) = Fit(info.DisplaySize());
        }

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
        await ffmpeg.RunAsync(new FfmpegJob(Args(o, visual, vocals is null ? beat : background, vocals, w, h, duration, tempo, encoder), video,
            TimeSpan.FromSeconds(duration), c.WorkFolder, "Dựng video karaoke"), c.Progress, ct);

        foreach (var file in new[] { video, beat, ass, lrc }) await outputs.RegisterOutputAsync(file, "karaoke", ct);
        return Io.Out([("video", video), ("outputAudio", beat), ("assFile", ass), ("lrcFile", lrc)], video, beat, ass, lrc);
    }

    // Nhạc nền đầu ra khoảng -14 LUFS (mức các nền tảng video chuẩn hoá về), true peak -1,5 dB.
    private const string Loudness = "loudnorm=I=-14:TP=-1.5:LRA=11";

    /// <summary>rubberband đổi tone không đổi tốc độ và ngược lại; mặc định thì để nguyên.</summary>
    private static string Shift(KaraokeRenderOptions o) => o.PitchSemitones == 0 && o.TempoPercent == 100 ? "anull"
        : string.Create(CultureInfo.InvariantCulture, $"rubberband=pitch={Math.Pow(2, o.PitchSemitones / 12.0):0.######}:tempo={o.TempoPercent / 100.0:0.###}");

    private static IReadOnlyList<SubtitleCue> Scale(IReadOnlyList<SubtitleCue> cues, double tempo) => tempo == 1 ? cues
        : [.. cues.Select(c => c with
        {
            Start = c.Start / tempo, End = c.End / tempo,
            Words = c.Words?.Select(w => w with { Start = w.Start / tempo, End = w.End / tempo }).ToList()
        })];

    /// <param name="audio">Không trộn giọng gốc: nhạc không lời đã xử lý xong (dùng thẳng). Có trộn: nền gốc, xử lý cùng track giọng trong graph.</param>
    private static List<string> Args(KaraokeRenderOptions o, string? visual, string audio, string? vocals, int w, int h, double duration, double tempo,
        EncoderProfile encoder)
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
        if (vocals is not null)
            graph += $";[1:a]{Shift(o)}[b];[2:a]{Shift(o)},volume={o.VocalVolume.ToString("0.###", CultureInfo.InvariantCulture)}[g];"
                     + $"[b][g]amix=inputs=2:normalize=0:duration=first,{Loudness}[a]";
        args.AddRange(["-filter_complex", graph, "-map", "[v]", "-map", vocals is null ? "1:a:0" : "[a]"]);
        args.AddRange(encoder.VideoArgs("veryfast", null, 20));
        args.AddRange(["-r", fps, "-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-t", duration.ToString("0.###", CultureInfo.InvariantCulture),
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
