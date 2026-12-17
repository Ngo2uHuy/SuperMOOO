namespace SuperMOOO.Media.Subtitles;

/// <param name="Spaced">Ngôn ngữ có dấu cách giữa từ (vi, en, ko…); false thì nối các từ liền nhau (zh, ja, th, km…).</param>
/// <param name="Title">Tên bài hiện giữa khung vài giây đầu; null = không hiện.</param>
public sealed record KaraokeLayout(int Width, int Height, string FontName, int FontSize, string TextColor = "#FFFFFF",
    string SungColor = "#FF6600", bool Spaced = true, string? Title = null, double TitleSeconds = 4);

/// <summary>
/// Phụ đề karaoke hai dòng xen kẽ: dòng chẵn ở trên căn trái, dòng lẻ ở dưới căn phải; câu kế hiện trước để người hát đọc trước.
/// Nghỉ dài (dạo đầu, gian tấu) thì hiện đếm ngược ● ● ● trước câu kế. Mỗi dòng phải có Words (mốc từng từ) để tô dần bằng \kf.
/// </summary>
public static class KaraokeAssBuilder
{
    public const double LongGap = 4;
    private const double Lead = 1.5;
    private const double GapLead = 3;
    private const double Tail = 0.6;

    public static string Write(IReadOnlyList<SubtitleCue> lines, KaraokeLayout l)
    {
        if (l.Width <= 0 || l.Height <= 0) throw new ArgumentException("Kích thước khung phải dương.", nameof(l));
        var side = (int)Math.Round(l.Width * 0.08);
        var bottom = (int)Math.Round(l.Height * 0.07);
        var row = (int)Math.Round(l.FontSize * 1.45);
        var outline = Math.Max(2, l.FontSize / 18);
        var sb = new StringBuilder(string.Create(CultureInfo.InvariantCulture,
            $"[Script Info]\nScriptType: v4.00+\nPlayResX: {l.Width}\nPlayResY: {l.Height}\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\n"));
        sb.Append("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
        var font = l.FontName.Replace(',', ' ');
        var sung = AssWriter.Color(l.SungColor, 0, "#FF6600");
        var text = AssWriter.Color(l.TextColor);
        var black = AssWriter.Color("#000000");
        void Style(string name, int size, string primary, int align, int marginV) =>
            sb.Append(string.Create(CultureInfo.InvariantCulture,
                $"Style: {name},{font},{size},{primary},{text},{black},{AssWriter.Color("#000000", 128)},-1,0,0,0,100,100,0,0,1,{outline},1,{align},{side},{side},{marginV},1\n"));
        Style("KTop", l.FontSize, sung, 1, bottom + row);
        Style("KBot", l.FontSize, sung, 3, bottom);
        Style("KCount", (int)Math.Round(l.FontSize * 0.6), sung, 1, bottom + row * 2);
        Style("KTitle", (int)Math.Round(l.FontSize * 1.2), text, 5, 0);

        var events = new StringBuilder("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
        void Event(double start, double end, string style, string body)
        {
            if (end - start < 0.01) return;
            events.Append("Dialogue: 0,").Append(TimeFormat.Ass(TimeSpan.FromSeconds(Math.Max(0, start)))).Append(',')
                .Append(TimeFormat.Ass(TimeSpan.FromSeconds(end))).Append(',').Append(style).Append(",,0,0,0,,").Append(body).Append('\n');
        }

        var cues = lines.Where(c => c.End > c.Start && c.Words is { Count: > 0 }).OrderBy(c => c.Start).ToList();
        var shows = new double[cues.Count];
        var slots = new int[cues.Count];
        var slotEnd = new[] { double.NegativeInfinity, double.NegativeInfinity };
        var slot = 0;
        double? pairShow = null;
        for (var i = 0; i < cues.Count; i++)
        {
            var start = cues[i].Start.TotalSeconds;
            var prevEnd = i == 0 ? 0 : cues[i - 1].End.TotalSeconds;
            var gap = start - prevEnd;
            if (i == 0 || gap >= LongGap)
            {
                // Sau nghỉ dài đọc lại từ dòng trên: hiện cả cặp dòng cùng lúc kèm đếm ngược.
                slot = 0;
                shows[i] = Math.Max(i == 0 ? 0 : prevEnd + 0.3, start - GapLead);
                if (gap >= LongGap)
                    for (var k = 3; k >= 1; k--)
                        Event(Math.Max(shows[i], start - k), start - k + 1, "KCount", "{\\fad(100,0)}" + string.Join(' ', Enumerable.Repeat("●", k)));
                pairShow = shows[i];
            }
            else
            {
                shows[i] = Math.Max(start - Lead, slotEnd[slot] + 0.05);
                if (pairShow is { } p) shows[i] = Math.Min(shows[i], Math.Max(p, slotEnd[slot] + 0.05));
                pairShow = null;
            }

            shows[i] = Math.Max(0, Math.Min(shows[i], start));
            slots[i] = slot;
            slotEnd[slot] = cues[i].End.TotalSeconds;
            slot = 1 - slot;
        }

        for (var i = 0; i < cues.Count; i++)
        {
            var end = cues[i].End.TotalSeconds;
            var next = Enumerable.Range(i + 1, cues.Count - i - 1).FirstOrDefault(j => slots[j] == slots[i], -1);
            var hide = next < 0 ? end + Tail * 2 : Math.Min(end + Tail, shows[next] - 0.01);
            Event(shows[i], Math.Max(hide, end), slots[i] == 0 ? "KTop" : "KBot", Line(cues[i], shows[i], l, l.Width - side * 2));
        }

        if (!string.IsNullOrWhiteSpace(l.Title))
        {
            var first = cues.Count > 0 ? shows[0] : l.TitleSeconds;
            Event(0, Math.Min(l.TitleSeconds, Math.Max(1.5, first - 0.2)), "KTitle", "{\\fad(300,300)}" + AssWriter.Escape(l.Title));
        }

        return sb.Append(events).ToString();
    }

    public static async Task WriteFileAsync(string path, IReadOnlyList<SubtitleCue> lines, KaraokeLayout layout, CancellationToken ct = default)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(path))!);
        await File.WriteAllTextAsync(path, Write(lines, layout), new UTF8Encoding(false), ct);
    }

    // \k chờ tới từ đầu, \kf tô dần từng từ; khoảng nghỉ giữa hai từ là \k rỗng để vệt tô dừng lại thay vì kéo chậm qua chỗ nghỉ.
    private static string Line(SubtitleCue cue, double show, KaraokeLayout l, double width)
    {
        var words = cue.Words!.Where(w => w.Text.Trim().Length > 0).ToList();
        var texts = words.Select((w, i) => AssWriter.Escape(l.Spaced ? w.Text.Trim() : w.Text.TrimStart()) + (l.Spaced && i + 1 < words.Count ? " " : "")).ToList();
        var sb = new StringBuilder("{\\fad(150,150)");
        var estimate = texts.Sum(t => t.Sum(ch => CharWidth(ch, l.FontSize)));
        // WrapStyle 2 không tự xuống dòng (xuống dòng sẽ đè lên dòng kia) nên dòng dài thì thu nhỏ ngang + dọc cho vừa.
        if (estimate > width)
        {
            var scale = Math.Max(50, (int)Math.Floor(100 * width / estimate)).ToString(CultureInfo.InvariantCulture);
            sb.Append("\\fscx").Append(scale).Append("\\fscy").Append(scale);
        }

        sb.Append('}');
        var lead = words[0].Start.TotalSeconds - show;
        if (lead > 0.01) sb.Append("{\\k").Append(AssWriter.Cs(lead)).Append('}');
        for (var i = 0; i < words.Count; i++)
        {
            var start = words[i].Start.TotalSeconds;
            var next = i + 1 < words.Count ? words[i + 1].Start.TotalSeconds : Math.Max(words[i].End.TotalSeconds, cue.End.TotalSeconds);
            var own = Math.Clamp(words[i].End.TotalSeconds - start, 0.01, Math.Max(0.01, next - start));
            var pause = next - start - own;
            if (pause < 0.25) own = Math.Max(0.01, next - start);
            sb.Append("{\\kf").Append(AssWriter.Cs(own)).Append('}').Append(texts[i]);
            if (pause >= 0.25 && i + 1 < words.Count) sb.Append("{\\k").Append(AssWriter.Cs(pause)).Append('}');
        }

        return sb.ToString();
    }

    // Ước lượng như AssWriter.BreakLong: chữ toàn khổ ≈ 1 em, còn lại ≈ 0,58 em (đậm); dấu ghép (Thái/Khmer) không chiếm bề ngang.
    private static double CharWidth(char ch, int size) => CharUnicodeInfo.GetUnicodeCategory(ch) switch
    {
        UnicodeCategory.NonSpacingMark or UnicodeCategory.EnclosingMark or UnicodeCategory.Format => 0,
        _ => size * (AssWriter.IsWide(ch) || ch is >= '぀' and <= 'ヿ' ? 1.0 : 0.58)
    };
}

/// <summary>LRC dạng enhanced: mốc dòng [mm:ss.xx] và mốc từng từ &lt;mm:ss.xx&gt; (trình phát hỗ trợ sẽ tô theo từ).</summary>
public static class LrcWriter
{
    public static string Write(IReadOnlyList<SubtitleCue> lines, bool spaced, string? title = null, string? language = null)
    {
        var sb = new StringBuilder();
        if (!string.IsNullOrWhiteSpace(title)) sb.Append("[ti:").Append(Clean(title)).Append("]\n");
        if (!string.IsNullOrWhiteSpace(language)) sb.Append("[la:").Append(language).Append("]\n");
        foreach (var cue in lines.OrderBy(c => c.Start))
        {
            sb.Append('[').Append(Stamp(cue.Start)).Append(']');
            if (cue.Words is not { Count: > 0 } words)
            {
                sb.Append(Clean(cue.Text)).Append('\n');
                continue;
            }

            for (var i = 0; i < words.Count; i++)
            {
                sb.Append('<').Append(Stamp(words[i].Start)).Append('>').Append(Clean(spaced ? words[i].Text.Trim() : words[i].Text.TrimStart()));
                if (spaced && i + 1 < words.Count) sb.Append(' ');
            }

            sb.Append('<').Append(Stamp(words[^1].End > cue.End ? words[^1].End : cue.End)).Append(">\n");
        }

        return sb.ToString();
    }

    private static string Clean(string text) => text.Replace("\r", " ").Replace("\n", " ").Replace("<", "").Replace(">", "").Replace("[", "(").Replace("]", ")");

    private static string Stamp(TimeSpan t)
    {
        var cs = (long)Math.Round(Math.Max(0, t.TotalSeconds) * 100);
        return string.Create(CultureInfo.InvariantCulture, $"{cs / 6000:00}:{cs / 100 % 60:00}.{cs % 100:00}");
    }
}
