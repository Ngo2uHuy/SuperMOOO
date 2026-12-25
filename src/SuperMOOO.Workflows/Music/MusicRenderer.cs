using System.Text;
using SuperMOOO.Media.Ffmpeg;

namespace SuperMOOO.Workflows.Music;

[Service]
public sealed class MusicRenderer(FfmpegRunner ffmpeg, IMediaProbe probe, IRuntimeResources resources, EncoderDetector encoders)
{
    private const int Fps = 30;

    public async Task RenderAsync(MusicProject project, string projectPath, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        MusicProjectStore.Validate(project);
        if (project.Tracks.Count == 0) throw new InvalidOperationException("Playlist chưa có bài nhạc.");
        var folder = Path.Combine(MusicProjectStore.Assets(projectPath, project), "render");
        Directory.CreateDirectory(folder);
        var tracks = project.Tracks;
        var audioHashes = new List<string>();
        var imageHashes = new List<string>();
        for (var i = 0; i < tracks.Count; i++)
        {
            ct.ThrowIfCancellationRequested();
            var track = tracks[i];
            if (!File.Exists(track.AudioPath)) throw new FileNotFoundException($"Bài {i + 1} chưa có file nhạc: {track.Title}", track.AudioPath);
            if (!project.Render.AudioOnly && !File.Exists(track.ImagePath)) throw new FileNotFoundException($"Bài {i + 1} chưa có ảnh nền: {track.Title}", track.ImagePath);
            var info = await probe.ProbeAsync(track.AudioPath!, ct);
            if (info.Audio is null || !double.IsFinite(info.Duration.TotalSeconds) || info.Duration.TotalSeconds is <= 0 or > 14400)
                throw new InvalidDataException($"Nhạc {track.Title} cần có audio, thời lượng tối đa 4 giờ.");
            if (!project.Render.AudioOnly)
            {
                var image = await probe.ProbeAsync(track.ImagePath!, ct);
                if (image.Video is null) throw new InvalidDataException($"Ảnh nền của {track.Title} không có luồng hình hợp lệ.");
            }
            audioHashes.Add(await MusicProjectStore.FileHashAsync(track.AudioPath!, ct));
            imageHashes.Add(project.Render.AudioOnly ? "" : await MusicProjectStore.FileHashAsync(track.ImagePath!, ct));
            var normalized = Path.Combine(folder, MusicProjectStore.Hash(new { version = 1, audio = audioHashes[i], project.Render.TargetLufs }) + ".wav");
            await CachedRunAsync(new FfmpegJob(["-i", track.AudioPath!, "-map", "0:a:0", "-vn", "-af",
                $"loudnorm=I={N(project.Render.TargetLufs)}:TP=-1.5:LRA=11", "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le", "-rf64", "auto"],
                normalized, info.Duration, Label: $"Chuẩn hoá {i + 1}/{tracks.Count}"), Stage(progress, i, tracks.Count * 4), ct);
            track.NormalizedAudioPath = normalized;
            track.DurationSeconds = (await probe.ProbeAsync(normalized, ct)).Duration.TotalSeconds;
            await MusicProjectStore.SaveAsync(project, projectPath, ct);
        }

        // Chỉ trộn hai đầu ngắn ở ranh giới để số bài tăng không kéo theo ghi lại toàn bộ mix ở mỗi lượt.
        var fades = Enumerable.Range(0, Math.Max(0, tracks.Count - 1))
            .Select(i => Math.Min(project.Render.CrossfadeSeconds, Math.Min(tracks[i].DurationSeconds, tracks[i + 1].DurationSeconds) / 2)).ToArray();
        var pieces = new List<string>();
        for (var i = 0; i < tracks.Count; i++)
        {
            var track = tracks[i];
            var head = i == 0 ? 0 : fades[i - 1];
            var tail = i == tracks.Count - 1 ? 0 : fades[i];
            var bodyDuration = track.DurationSeconds - head - tail;
            if (bodyDuration > 0.00001)
            {
                if (head == 0 && tail == 0) pieces.Add(track.NormalizedAudioPath!);
                else
                {
                    var body = Path.Combine(folder, MusicProjectStore.Hash(new { version = 1, audio = Path.GetFileName(track.NormalizedAudioPath), head, tail }) + ".wav");
                    await CachedRunAsync(new FfmpegJob(["-ss", N(head), "-i", track.NormalizedAudioPath!, "-t", N(bodyDuration),
                        "-map", "0:a:0", "-c:a", "pcm_s16le", "-ar", "48000", "-ac", "2", "-rf64", "auto"], body,
                        TimeSpan.FromSeconds(bodyDuration), Label: $"Chuẩn bị thân bài {i + 1}"), null, ct);
                    pieces.Add(body);
                }
            }
            if (tail > 0)
            {
                var transition = Path.Combine(folder, MusicProjectStore.Hash(new { version = 2, left = Path.GetFileName(track.NormalizedAudioPath),
                    right = Path.GetFileName(tracks[i + 1].NormalizedAudioPath), tail }) + ".wav");
                await CachedRunAsync(new FfmpegJob(["-ss", N(track.DurationSeconds - tail), "-t", N(tail), "-i", track.NormalizedAudioPath!,
                    "-t", N(tail), "-i", tracks[i + 1].NormalizedAudioPath!, "-filter_complex",
                    $"[0:a][1:a]acrossfade=d={N(tail)}:c1=qsin:c2=qsin,alimiter=limit=0.841395:level=false:latency=true[a]", "-map", "[a]", "-c:a", "pcm_s16le", "-ar", "48000", "-ac", "2"],
                    transition, TimeSpan.FromSeconds(tail), Label: $"Crossfade {i + 1}/{fades.Length}"), null, ct);
                pieces.Add(transition);
            }
            progress?.Report(new ProgressInfo(0.25 + 0.15 * (i + 1) / tracks.Count, $"Đã ghép audio {i + 1}/{tracks.Count}"));
        }
        var audioKey = MusicProjectStore.Hash(new { version = 1, pieces = pieces.Select(Path.GetFileName).ToArray() });
        var mixedAudio = pieces.Count == 1 ? pieces[0] : Path.Combine(folder, audioKey + "_playlist.wav");
        if (pieces.Count > 1)
        {
            var list = await ConcatListAsync(folder, pieces, ct);
            await CachedRunAsync(new FfmpegJob(["-f", "concat", "-safe", "0", "-i", list, "-map", "0:a:0", "-c:a", "copy", "-rf64", "auto"],
                mixedAudio, TimeSpan.FromSeconds(tracks.Sum(t => t.DurationSeconds) - fades.Sum()), Label: "Xuất WAV playlist"), null, ct);
        }
        var total = (await probe.ProbeAsync(mixedAudio, ct)).Duration.TotalSeconds;
        var chapters = new List<MusicChapter>();
        var start = 0d;
        for (var i = 0; i < tracks.Count; i++)
        {
            var duration = i == tracks.Count - 1 ? total - start : tracks[i].DurationSeconds - fades[i];
            chapters.Add(new MusicChapter(tracks[i].Id, tracks[i].Title, start, duration));
            start += duration;
        }
        if (project.Render.AudioOnly)
        {
            project.OutputAudioPath = mixedAudio;
            project.OutputVideoPath = null;
            project.ThumbnailPath = null;
            project.Chapters = chapters;
            project.MetadataPath = Path.Combine(folder, audioKey + "_audio_metadata.json");
            await MusicProjectStore.WriteJsonAsync(project.MetadataPath,
                new { project.Title, description = Description(project), project.OutputAudioPath, chapters }, ct);
            project.RenderFingerprint = MusicProjectStore.RenderFingerprint(project);
            await MusicProjectStore.SaveAsync(project, projectPath, ct);
            progress?.Report(new ProgressInfo(1, "Đã ghép playlist WAV, cân bằng âm lượng và chuyển bài."));
            return;
        }
        var encoder = await encoders.SelectAsync(resources.Plan.Encoder, ct);
        var renderKey = MusicProjectStore.Hash(new { version = 3, encoder.Key, audioKey, imageHashes, titles = tracks.Select(t => t.Title).ToArray(), project.Render });
        var output = Path.Combine(folder, renderKey + "_playlist.mp4");
        var videos = new List<string>();
        for (var i = 0; i < tracks.Count; i++)
        {
            var chapter = chapters[i];
            var firstFrame = (long)Math.Round(chapter.StartSeconds * Fps);
            var endFrame = i == tracks.Count - 1 ? (long)Math.Ceiling(total * Fps)
                : (long)Math.Round((chapter.StartSeconds + chapter.DurationSeconds) * Fps);
            var frames = Math.Max(1, endFrame - firstFrame);
            var clipKey = MusicProjectStore.Hash(new { version = 4, encoder.Key,
                audio = project.Render.Waveform ? audioKey : null, image = imageHashes[i],
                title = project.Render.ShowTitle ? tracks[i].Title : null,
                offset = project.Render.Waveform ? chapter.StartSeconds : 0, frames,
                project.Render.Height, project.Render.SlowPan, project.Render.Waveform, project.Render.ShowTitle, project.Render.Export });
            var clip = Path.Combine(folder, clipKey + "_visual.mp4");
            await RenderVisualAsync(tracks[i], mixedAudio, firstFrame / (double)Fps, frames, project.Render, encoder, clip, folder,
                Stage(progress, tracks.Count * 2 + i, tracks.Count * 4), ct);
            videos.Add(clip);
            if (project.Render.ExportIndividualVideos)
            {
                var individualFrames = (long)Math.Ceiling(tracks[i].DurationSeconds * Fps);
                var individualKey = MusicProjectStore.Hash(new { version = 4, encoder.Key, audio = Path.GetFileName(tracks[i].NormalizedAudioPath),
                    image = imageHashes[i], tracks[i].Title, project.Render });
                var visualKey = MusicProjectStore.Hash(new { version = 4, encoder.Key,
                    audio = project.Render.Waveform ? Path.GetFileName(tracks[i].NormalizedAudioPath) : null,
                    image = imageHashes[i], title = project.Render.ShowTitle ? tracks[i].Title : null, individualFrames,
                    project.Render.Height, project.Render.SlowPan, project.Render.Waveform, project.Render.ShowTitle, project.Render.Export });
                var visual = Path.Combine(folder, visualKey + "_individual_visual.mp4");
                await RenderVisualAsync(tracks[i], tracks[i].NormalizedAudioPath!, 0, individualFrames, project.Render, encoder, visual, folder, null, ct);
                var individual = Path.Combine(folder, individualKey + "_track.mp4");
                await MuxAsync(visual, tracks[i].NormalizedAudioPath!, individual, tracks[i].DurationSeconds, project.Render, null, ct);
                tracks[i].OutputVideoPath = individual;
            }
            tracks[i].ManifestPath = Path.Combine(MusicProjectStore.Assets(projectPath, project), tracks[i].Id + ".json");
            await MusicProjectStore.WriteJsonAsync(tracks[i].ManifestPath!, tracks[i], ct);
            await MusicProjectStore.SaveAsync(project, projectPath, ct);
        }
        var videoList = await ConcatListAsync(folder, videos, ct);
        var mute = videos.Count == 1 ? videos[0] : Path.Combine(folder, renderKey + "_mute.mp4");
        if (videos.Count > 1)
            await CachedRunAsync(new FfmpegJob(["-f", "concat", "-safe", "0", "-i", videoList, "-map", "0:v:0", "-an", "-c:v", "copy"],
                mute, TimeSpan.FromSeconds(total), Label: "Ghép hình playlist"), null, ct);
        await MuxAsync(mute, mixedAudio, output, total, project.Render, Stage(progress, 3, 4), ct);
        var thumbnail = Path.Combine(folder, renderKey + "_thumbnail.jpg");
        await CachedRunAsync(new FfmpegJob(["-i", output, "-frames:v", "1", "-q:v", "2", "-update", "1"], thumbnail, Light: true), null, ct);
        project.OutputAudioPath = mixedAudio;
        project.OutputVideoPath = output;
        project.ThumbnailPath = thumbnail;
        project.Chapters = chapters;
        project.MetadataPath = Path.Combine(folder, renderKey + "_metadata.json");
        await MusicProjectStore.WriteJsonAsync(project.MetadataPath, new { project.Title, description = Description(project),
            project.ThumbnailPath, project.OutputAudioPath, project.OutputVideoPath, chapters, tracks }, ct);
        await File.WriteAllTextAsync(Path.Combine(folder, renderKey + "_title.txt"), project.Title, Encoding.UTF8, ct);
        await File.WriteAllTextAsync(Path.Combine(folder, renderKey + "_description.txt"), Description(project), Encoding.UTF8, ct);
        await File.WriteAllLinesAsync(Path.Combine(folder, renderKey + "_chapters.txt"), chapters.Select(ChapterLine), Encoding.UTF8, ct);
        project.RenderFingerprint = MusicProjectStore.RenderFingerprint(project);
        await MusicProjectStore.SaveAsync(project, projectPath, ct);
        progress?.Report(new ProgressInfo(1, "Đã xuất playlist, WAV, ảnh thu nhỏ và metadata."));
    }

    private async Task RenderVisualAsync(MusicTrack track, string audio, double offset, long frames, MusicRenderOptions options,
        EncoderProfile encoder, string output, string folder, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        if (File.Exists(output) && new FileInfo(output).Length > 0) return;
        var plan = ExportPlan.Resolve(options.Export, (0, 0), Fps);
        var (w, h) = plan is null ? (options.Height * 16 / 9, options.Height) : (plan.Width, plan.Height);
        var args = new List<string> { "-loop", "1", "-framerate", Fps.ToString(CultureInfo.InvariantCulture), "-i", track.ImagePath! };
        if (options.Waveform) args.AddRange(["-ss", N(offset), "-i", audio]);
        var filters = new StringBuilder(plan is null ? $"[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1"
            : plan.FitGraph("0:v", "fit", (0, 0)) + ";[fit]null");
        if (options.SlowPan)
            filters.Append($",zoompan=z='1+0.06*on/{frames}':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s={w}x{h}:fps={Fps}");
        if (options.ShowTitle)
        {
            var textFile = MusicProjectStore.Hash(track.Title) + ".txt";
            await File.WriteAllTextAsync(Path.Combine(folder, textFile), WrapTitle(track.Title), new UTF8Encoding(false), ct);
            var font = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Fonts), "segoeui.ttf");
            if (!File.Exists(font)) throw new FileNotFoundException("Không tìm thấy font Segoe UI để vẽ tên bài.", font);
            filters.Append($",drawtext=fontfile='{FilterPath(font)}':textfile='{textFile}':expansion=none:fontsize={h / 30}:fontcolor=white:" +
                $"x=(w-text_w)/2:y=h/12:box=1:boxcolor=black@0.55:boxborderw={h / 60}");
        }
        filters.Append("[bg]");
        if (options.Waveform)
            filters.Append($";[1:a]aformat=channel_layouts=mono,showwaves=s={w - 80}x{h / 7}:mode=cline:rate={Fps}:colors=white@0.8[wave];" +
                "[bg][wave]overlay=x=40:y=H-h-40:eof_action=pass[v]");
        else filters.Append(";[bg]null[v]");
        args.AddRange(["-filter_complex", filters.ToString(), "-map", "[v]", "-frames:v", frames.ToString(CultureInfo.InvariantCulture),
            "-an", "-r", Fps.ToString(CultureInfo.InvariantCulture)]);
        args.AddRange(plan?.VideoArgs(encoder, "veryfast") ?? encoder.VideoArgs("veryfast", null, 20));
        await CachedRunAsync(new FfmpegJob(args, output, TimeSpan.FromSeconds(frames / (double)Fps), folder, "Dựng hình: " + track.Title), progress, ct);
    }

    private Task MuxAsync(string video, string audio, string output, double duration, MusicRenderOptions options, IProgress<ProgressInfo>? progress, CancellationToken ct) =>
        CachedRunAsync(new FfmpegJob(["-i", video, "-i", audio, "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac",
            "-b:a", $"{ExportPlan.Resolve(options.Export, (0, 0), Fps)?.AudioKbps ?? 192}k", "-ar", "48000", "-t", N(duration), "-movflags", "+faststart"],
            output, TimeSpan.FromSeconds(duration), Label: "Xuất video nhạc"), progress, ct);

    private async Task CachedRunAsync(FfmpegJob job, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        ct.ThrowIfCancellationRequested();
        if (job.Output is not null && File.Exists(job.Output) && new FileInfo(job.Output).Length > 0) return;
        await ffmpeg.RunAsync(job, progress, ct);
    }

    private static async Task<string> ConcatListAsync(string folder, IReadOnlyList<string> files, CancellationToken ct)
    {
        var path = Path.Combine(folder, MusicProjectStore.Hash(files) + ".concat");
        // Chỉ tham chiếu basename của các asset băm do workflow tạo trong cùng thư mục.
        await File.WriteAllLinesAsync(path, files.Select(f => "file '" + Path.GetFileName(f) + "'"), new UTF8Encoding(false), ct);
        return path;
    }

    internal static string Description(MusicProject project) => project.Description.Trim() + "\n\n" + string.Join('\n', project.Chapters.Select(ChapterLine));
    internal static string ChapterLine(MusicChapter chapter)
    {
        var seconds = (long)Math.Floor(chapter.StartSeconds);
        var time = seconds >= 3600 ? $"{seconds / 3600}:{seconds % 3600 / 60:00}:{seconds % 60:00}" : $"{seconds / 60:00}:{seconds % 60:00}";
        return time + " " + chapter.Title.Replace('\r', ' ').Replace('\n', ' ');
    }
    internal static string WrapTitle(string title)
    {
        var words = title.Replace('\r', ' ').Replace('\n', ' ').Split(' ', StringSplitOptions.RemoveEmptyEntries);
        var text = new StringBuilder(); var line = 0;
        foreach (var word in words)
        {
            if (line > 0 && line + word.Length > 55) { text.Append('\n'); line = 0; }
            else if (line > 0) { text.Append(' '); line++; }
            text.Append(word); line += word.Length;
        }
        return text.ToString();
    }
    internal static string FilterPath(string path) => path.Replace('\\', '/').Replace(":", "\\:").Replace("'", "\\'");
    private static string N(double value) => value.ToString("0.########", CultureInfo.InvariantCulture);
    private static IProgress<ProgressInfo>? Stage(IProgress<ProgressInfo>? progress, int index, int count) =>
        progress is null ? null : new StageProgress(progress, index, count);
    private sealed class StageProgress(IProgress<ProgressInfo> progress, int index, int count) : IProgress<ProgressInfo>
    {
        public void Report(ProgressInfo value) => progress.Report(new ProgressInfo((index + value.Fraction) / count, value.Message));
    }
}
