using SuperMOOO.Media.Effects;

namespace SuperMOOO.Media.Ffmpeg;

/// <summary>Thông số xuất đã tính cho một nguồn cụ thể từ <see cref="ExportSettings"/> (null = "Giữ nguyên nguồn", màn tự encode như trước).</summary>
/// <param name="KeepFps">Giữ fps nguồn (≤ 60): không ép -r.</param>
/// <param name="Preset">null = preset mặc định của màn.</param>
public sealed record ExportPlan(ExportTarget Target, string Quality, string Fit, int Width, int Height, int Fps, bool KeepFps,
    int VideoKbps, int AudioKbps, int Crf, string? Preset, IReadOnlyList<string> Warnings)
{
    /// <summary>Keyframe mỗi ~2 s: nền tảng cắt đoạn/tua nhanh hơn, không phình file.</summary>
    public int Gop => Math.Max(1, Fps * 2);

    /// <param name="source">Kích thước hiển thị của nguồn (đã xoay).</param>
    /// <param name="sourceFps">fps nguồn; ≤ 0 (không rõ) hoặc &gt; 60 thì xuất 30.</param>
    /// <param name="canvas">Khung đã cố định ở màn (vd. Reup chỉnh tay); null = khung của preset.</param>
    public static ExportPlan? Resolve(ExportSettings? settings, (int Width, int Height) source, double sourceFps, (int Width, int Height)? canvas = null)
    {
        if (settings is null) return null;
        var target = ExportTargets.Find(settings.Target);
        if (!target.IsPreset) return null;

        var warnings = new List<string>();
        var quality = ExportQualities.All.Contains(settings.Quality) ? settings.Quality : ExportQualities.Standard;
        if (quality == ExportQualities.UltraHd && !target.AllowsUltraHd)
        {
            warnings.Add($"4K chỉ dùng cho YouTube ngang; {target.Label} xuất mức Cao.");
            quality = ExportQualities.High;
        }

        if (quality == ExportQualities.UltraHd && Math.Min(source.Width, source.Height) is > 0 and < 2160)
            warnings.Add("Nguồn nhỏ hơn 4K: phóng lên 4K không nét hơn, chỉ nặng file; nên chọn mức Cao.");

        var shortSide = quality switch { ExportQualities.Draft => 720, ExportQualities.UltraHd => 2160, _ => 1080 };
        var (w, h) = canvas ?? AspectRatio.Parse(target.Aspect).Canvas(shortSide, source);
        var keep = sourceFps is > 0 and <= 60;
        var fps = keep ? Math.Max(1, (int)Math.Round(sourceFps)) : 30;

        var kbps = ExportTargets.VideoKbps(w, h, fps);
        if (quality == ExportQualities.High) kbps = (int)Math.Round(kbps * target.HighFactor / 500) * 500;
        var audio = target.AudioKbps[quality switch { ExportQualities.Draft => 0, ExportQualities.Standard => 1, _ => 2 }];
        var (crf, preset) = quality switch
        {
            ExportQualities.Draft => (25, "veryfast"),
            ExportQualities.High => (19, "medium"),
            ExportQualities.UltraHd => (20, (string?)null),
            _ => (21, (string?)null)
        };
        var fit = ExportFits.All.Contains(settings.Fit) ? settings.Fit : ExportFits.Blur;
        return new ExportPlan(target, quality, fit, w, h, fps, keep, kbps, audio, crf, preset, warnings);
    }

    /// <summary>
    /// H.264 yuv420p. x264: CRF có trần (maxrate = bitrate khuyến nghị) để cảnh tĩnh nhẹ file mà cảnh động không vượt mức nền tảng nhận tốt;
    /// encoder phần cứng: VBR với -b:v khuyến nghị, đỉnh 1,5 lần.
    /// </summary>
    public string[] VideoArgs(EncoderProfile profile, string fallbackPreset)
    {
        var preset = Preset ?? fallbackPreset;
        var args = new List<string>();
        if (profile == EncoderProfile.X264)
        {
            args.AddRange(profile.VideoArgs(preset, null, Crf));
            args.AddRange(["-maxrate", Kbps(VideoKbps), "-bufsize", Kbps(VideoKbps * 2), "-profile:v", "high"]);
        }
        else
        {
            args.AddRange(profile.VideoArgs(preset, VideoKbps));
            if (profile == EncoderProfile.Amf) args.AddRange(["-rc", "vbr_peak"]);
            args.AddRange(["-maxrate", Kbps(VideoKbps * 3 / 2), "-bufsize", Kbps(VideoKbps * 2)]);
        }

        args.AddRange(["-g", Gop.ToString(CultureInfo.InvariantCulture)]);
        if (!KeepFps) args.AddRange(["-r", Fps.ToString(CultureInfo.InvariantCulture)]);
        return [.. args];
    }

    public string[] AudioArgs() => ["-c:a", "aac", "-b:a", Kbps(AudioKbps), "-ar", "48000"];

    /// <summary>Đoạn filter_complex khớp nguồn vào khung của preset.</summary>
    public string FitGraph(string input, string output, (int Width, int Height) source) => FrameFit.Graph(input, output, Width, Height, Fit, source);

    /// <summary>Dòng tóm tắt hiển thị ở picker, vd. "1080×1920 · 30 fps · ~8 Mbps · AAC 192 kbps".</summary>
    public string Summary => $"{Width}×{Height} · {(KeepFps ? "fps nguồn" : Fps + " fps")} · ~{VideoKbps / 1000d:0.#} Mbps · AAC {AudioKbps} kbps";

    /// <summary>Khung hồ sơ Reup (S06/S08/S07) tương ứng preset.</summary>
    public CanvasOptions ReupCanvas => new(Target.Aspect, Fit == ExportFits.Crop ? "Cover" : "Contain", Fit == ExportFits.Blur);

    /// <summary>Hồ sơ Reup đi theo preset: khung, cạnh ngắn, 30 fps, bitrate theo preset. null/"giữ nguồn" = hồ sơ giữ nguyên.</summary>
    public static ReupEffectProfile ApplyTo(ReupEffectProfile profile, ExportSettings? settings) =>
        Resolve(settings, (0, 0), 30) is not { } plan ? profile : profile with
        {
            Canvas = plan.ReupCanvas,
            Output = profile.Output with { Height = Math.Min(plan.Width, plan.Height), Fps = 30, BitrateKbps = null, Export = settings }
        };

    /// <summary>
    /// Cảnh báo sau khi xuất theo preset: nguồn nhỏ hơn 4K mà chọn 4K, quá thời lượng hoặc dung lượng của nền tảng (đo trên file ra).
    /// Lỗi đọc file nguồn/kết quả chỉ làm thiếu cảnh báo, không làm hỏng job đã xuất xong.
    /// </summary>
    public static async Task<IReadOnlyList<string>> CheckAsync(IMediaProbe probe, ExportSettings? settings, string output, string? source, CancellationToken ct)
    {
        var target = ExportTargets.Find(settings?.Target);
        if (!target.IsPreset || !File.Exists(output)) return [];
        var list = new List<string>();
        (int, int) size = (0, 0);
        double fps = 30;
        if (source is not null && File.Exists(source))
            try
            {
                var info = await probe.ProbeAsync(source, ct);
                if (info.Video is { } v) (size, fps) = (info.DisplaySize(), v.Fps);
            }
            catch (MediaProbeException) { }
        if (Resolve(settings, size, fps) is { } plan) list.AddRange(plan.Warnings);
        try
        {
            var result = await probe.ProbeAsync(output, ct);
            list.AddRange(ExportTargets.LimitWarnings(target, result.Duration.TotalSeconds, new FileInfo(output).Length));
        }
        catch (MediaProbeException) { }
        return list;
    }

    private static string Kbps(int value) => value.ToString(CultureInfo.InvariantCulture) + "k";
}
