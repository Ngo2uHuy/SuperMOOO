using SuperMOOO.Media.Ffmpeg;

namespace SuperMOOO.Media.Effects;

/// <summary>Đưa khung nguồn vào canvas w×h theo <see cref="ExportFits"/>; dùng chung cho Reup, lồng tiếng, timeline và preset "Xuất cho".</summary>
public static class FrameFit
{
    /// <summary>Đoạn filter_complex từ nhãn <paramref name="input"/> tới <paramref name="output"/> (không kèm ngoặc vuông).</summary>
    public static string Graph(string input, string output, int w, int h, string fit, (int Width, int Height) source)
    {
        if (fit == ExportFits.Crop)
            return $"[{input}]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1[{output}]";

        var sameRatio = source.Height > 0 && Math.Abs((double)source.Width / source.Height - (double)w / h) < 0.01;
        if (fit == ExportFits.Blur && !sameRatio)
        {
            // Nền mờ cần nguồn hai lần nên phải split; làm ở 1/8 khung rồi phóng lại: nhìn như boxblur=25:5 trên khung đầy đủ nhưng nhanh ~5 lần
            // (đo 1080x1920: 25,6 s → 5,1 s cho 30 s video).
            var (bw, bh) = (Fmt.Even(w / 8d), Fmt.Even(h / 8d));
            return $"[{input}]split=2[{output}bgsrc][{output}fgsrc];"
                   + $"[{output}bgsrc]scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},boxblur=3:2,scale={w}:{h}:flags=bilinear[{output}bg];"
                   + $"[{output}fgsrc]scale={w}:{h}:force_original_aspect_ratio=decrease[{output}fg];"
                   + $"[{output}bg][{output}fg]overlay=(W-w)/2:(H-h)/2,setsar=1[{output}]";
        }

        return $"[{input}]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black,setsar=1[{output}]";
    }
}
