using System.Text;
using SuperMOOO.Media.Subtitles;

namespace SuperMOOO.Workflows.Karaoke;

/// <summary>Dòng karaoke đã có mốc; MatchedRatio = tỉ lệ từ/ký tự lời dán khớp được với ASR (1 khi dùng chữ ASR).</summary>
public sealed record KaraokeLines(IReadOnlyList<SubtitleCue> Lines, double MatchedRatio);

/// <summary>
/// Gắn mốc thời gian cho lời bài hát: không có lời dán thì dùng chữ ASR (chia dòng theo chỗ nghỉ); có lời thì căn lời dán với chữ ASR bằng
/// Needleman-Wunsch toàn cục (điệp khúc lặp vẫn khớp đúng lượt), chữ ASR chỉ để lấy mốc. Ngôn ngữ có dấu cách căn theo từ (so gần đúng),
/// ngôn ngữ viết liền căn theo ký tự. Từ không khớp được nội suy giữa hai mốc khớp gần nhất.
/// </summary>
public static class LyricAligner
{
    private static readonly HashSet<string> Unspaced = ["zh", "ja", "th", "km", "lo", "my", "yue", "bo"];
    // Chữ Thái/Khmer/Lào/Miến: tô theo cụm từ Whisper tách được thay vì từng ký tự (chữ ghép, dấu trên/dưới).
    private static readonly HashSet<string> ClusterScripts = ["th", "km", "lo", "my"];
    private const int MaxCells = 40_000_000;

    public static string Primary(string language) => language.Split('-')[0].ToLowerInvariant();

    public static bool IsSpaced(string language) => !Unspaced.Contains(Primary(language));

    public static KaraokeLines Build(Transcript transcript, IReadOnlyList<string> lyrics, string language)
    {
        var spaced = IsSpaced(language);
        var words = transcript.Segments.SelectMany(s => s.Words ?? []).Where(w => w.Text.Trim().Length > 0 && w.End >= w.Start)
            .OrderBy(w => w.Start).ToList();
        var lines = lyrics.Select(l => l.Trim()).Where(l => l.Length > 0).ToList();
        if (lines.Count == 0) return new KaraokeLines(FromAsr(transcript, language), 1);

        var units = spaced ? WordUnits(lines) : SegmentUnits(lines, language);
        var matched = spaced ? AlignWords(units, words) : AlignChars(units, words);
        if (NeedsAsrClusters(language)) units = MergeClusters(units);
        Interpolate(units, words, transcript.Duration.TotalSeconds, spaced);

        var cues = new List<SubtitleCue>();
        foreach (var group in units.GroupBy(u => u.Line))
        {
            var list = group.ToList();
            var timings = list.Select(u => new WordTiming(TimeSpan.FromSeconds(u.Start!.Value), TimeSpan.FromSeconds(u.End!.Value), u.Text, u.Matched ? 1 : 0)).ToList();
            var start = timings[0].Start;
            var end = timings.Max(t => t.End);
            if (end <= start) end = start + TimeSpan.FromSeconds(0.3);
            cues.Add(new SubtitleCue(cues.Count + 1, start, end, lines[group.Key], timings));
        }

        return new KaraokeLines(cues, matched);
    }

    private sealed class Unit(string text, int line, bool lineStart, int weight)
    {
        public string Text { get; set; } = text;
        public int Line { get; } = line;
        public bool LineStart { get; } = lineStart;
        public int Weight { get; set; } = weight;
        public string Key { get; init; } = "";
        public double? Start { get; set; }
        public double? End { get; set; }
        public int AsrWord { get; set; } = -1;
        public bool Matched => AsrWord >= 0;
    }

    // ---------- Không có lời dán: dòng = đoạn ASR, tách đoạn dài ở chỗ nghỉ ----------

    // Windows không có từ điển cho chữ Thái/Khmer/Lào/Miến (WordsSegmenter ra "und" = từng cụm ký tự): gộp theo từ Whisper.
    private static bool NeedsAsrClusters(string language) => ClusterScripts.Contains(Primary(language)) && !TextSegmenter.HasDictionary(language);

    private static List<SubtitleCue> FromAsr(Transcript transcript, string language)
    {
        var spaced = IsSpaced(language);
        var cues = new List<SubtitleCue>();
        foreach (var segment in transcript.Segments.Where(s => s.End > s.Start && s.Text.Trim().Length > 0))
        {
            var words = segment.Words is { Count: > 0 } w
                ? spaced ? w.Where(x => x.Text.Trim().Length > 0).Select(x => x with { Text = x.Text.Trim() }).ToList() : Resegment(w, language)
                : Spread(segment, language);
            if (words.Count == 0) continue;
            foreach (var part in Split(words, spaced))
                cues.Add(new SubtitleCue(cues.Count + 1, part[0].Start, part.Max(x => x.End), string.Join(spaced ? " " : "", part.Select(x => x.Text)), part));
        }

        return cues;
    }

    /// <summary>
    /// Chữ viết liền: token Whisper có thể cắt giữa chữ ghép (vd. dấu nguyên âm Thái đứng riêng) nên tách lại chữ của đoạn bằng
    /// <see cref="TextSegmenter"/>; mỗi từ lấy mốc từ các ký tự của nó (ký tự mang mốc của token Whisper chứa nó, chia đều trong token).
    /// </summary>
    private static List<WordTiming> Resegment(IReadOnlyList<WordTiming> words, string language)
    {
        var chars = new List<(double Start, double End, int Word)>();
        var text = new StringBuilder();
        for (var w = 0; w < words.Count; w++)
        {
            var t = words[w].Text.Trim();
            var d = (words[w].End - words[w].Start).TotalSeconds / Math.Max(1, t.Length);
            for (var k = 0; k < t.Length; k++) chars.Add((words[w].Start.TotalSeconds + d * k, words[w].Start.TotalSeconds + d * (k + 1), w));
            text.Append(t);
        }

        var units = new List<(string Text, double Start, double End, int Word)>();
        var pos = 0;
        foreach (var piece in TextSegmenter.Words(text.ToString(), language))
        {
            var span = chars.GetRange(pos, piece.Length);
            pos += piece.Length;
            var unit = (piece, span.Min(c => c.Start), span.Max(c => c.End), span[0].Word);
            if (NeedsAsrClusters(language) && units.Count > 0 && units[^1].Word == unit.Item4)
                units[^1] = (units[^1].Text + piece, units[^1].Start, unit.Item3, units[^1].Word);
            else units.Add(unit);
        }

        return units.Select(u => new WordTiming(TimeSpan.FromSeconds(u.Start), TimeSpan.FromSeconds(u.End), u.Text, 1)).ToList();
    }

    private static List<WordTiming> Spread(TranscriptSegment s, string language)
    {
        var spaced = IsSpaced(language);
        var tokens = spaced ? s.Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries).ToList() : [.. TextSegmenter.Words(s.Text.Trim(), language)];
        var total = Math.Max(1, tokens.Sum(t => t.Length));
        var length = (s.End - s.Start).TotalSeconds;
        var result = new List<WordTiming>();
        var cursor = s.Start.TotalSeconds;
        foreach (var t in tokens)
        {
            var d = length * t.Length / total;
            result.Add(new WordTiming(TimeSpan.FromSeconds(cursor), TimeSpan.FromSeconds(cursor + d), t, 0));
            cursor += d;
        }

        return result;
    }

    private static IEnumerable<List<WordTiming>> Split(List<WordTiming> w, bool spaced)
    {
        var size = spaced ? w.Count : w.Sum(x => x.Text.Length);
        var max = spaced ? 10 : 18;
        var cut = -1;
        var best = 1.5;
        for (var i = 1; i < w.Count; i++)
        {
            var gap = (w[i].Start - w[i - 1].End).TotalSeconds;
            if (gap > best) { best = gap; cut = i; }
        }

        if (cut < 0 && size > max && w.Count > 1)
        {
            best = double.NegativeInfinity;
            for (var i = Math.Max(1, w.Count / 3); i <= Math.Min(w.Count - 1, Math.Max(1, 2 * w.Count / 3)); i++)
            {
                var gap = (w[i].Start - w[i - 1].End).TotalSeconds;
                if (gap > best) { best = gap; cut = i; }
            }
        }

        if (cut <= 0)
        {
            yield return w;
            yield break;
        }

        foreach (var part in Split(w[..cut], spaced)) yield return part;
        foreach (var part in Split(w[cut..], spaced)) yield return part;
    }

    // ---------- Có lời dán ----------

    private static List<Unit> WordUnits(List<string> lines)
    {
        var units = new List<Unit>();
        for (var l = 0; l < lines.Count; l++)
        {
            var tokens = lines[l].Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
            for (var i = 0; i < tokens.Length; i++)
            {
                var key = Normalize(tokens[i]);
                units.Add(new Unit(tokens[i], l, i == 0, Math.Max(1, key.Length)) { Key = key });
            }
        }

        return units;
    }

    /// <summary>
    /// Đơn vị tô = từ do <see cref="TextSegmenter"/> tách (máy không có từ điển thì là từng cụm ký tự); dấu câu và khoảng trắng dính vào từ trước
    /// để giữ nguyên cách viết của lời dán. Việc căn với ASR vẫn theo từng ký tự bên trong các đơn vị này.
    /// </summary>
    private static List<Unit> SegmentUnits(List<string> lines, string language)
    {
        var units = new List<Unit>();
        for (var l = 0; l < lines.Count; l++)
        {
            var first = units.Count;
            foreach (var element in TextSegmenter.Words(lines[l], language))
            {
                var key = Normalize(element);
                if (key.Length == 0 && units.Count > first) { units[^1].Text += element; continue; }
                units.Add(new Unit(element, l, units.Count == first, Math.Max(1, key.Length)) { Key = key });
            }
        }

        return units;
    }

    private static double AlignWords(List<Unit> units, List<WordTiming> words)
    {
        var keys = words.Select(w => Normalize(w.Text)).ToList();
        var pairs = Align(units.Count, keys.Count, (i, j) =>
        {
            if (units[i].Key.Length == 0 || keys[j].Length == 0) return -2;
            if (units[i].Key == keys[j]) return 3;
            var max = Math.Max(units[i].Key.Length, keys[j].Length);
            return 1 - (double)Levenshtein(units[i].Key, keys[j]) / max >= 0.6 ? 1 : -2;
        });
        foreach (var (i, j) in pairs)
        {
            units[i].Start = words[j].Start.TotalSeconds;
            units[i].End = words[j].End.TotalSeconds;
            units[i].AsrWord = j;
        }

        var total = units.Count(u => u.Key.Length > 0);
        return total == 0 ? 0 : (double)pairs.Count / total;
    }

    private static double AlignChars(List<Unit> units, List<WordTiming> words)
    {
        // Chuỗi ký tự hai phía; mốc ký tự ASR chia đều trong từ chứa nó.
        var userChars = new List<(char Ch, int Unit)>();
        for (var u = 0; u < units.Count; u++)
            foreach (var ch in units[u].Key) userChars.Add((ch, u));
        var asrChars = new List<(char Ch, double Start, double End, int Word)>();
        for (var w = 0; w < words.Count; w++)
        {
            var key = Normalize(words[w].Text);
            var s = words[w].Start.TotalSeconds;
            var d = (words[w].End - words[w].Start).TotalSeconds / Math.Max(1, key.Length);
            for (var k = 0; k < key.Length; k++) asrChars.Add((key[k], s + d * k, s + d * (k + 1), w));
        }

        var pairs = Align(userChars.Count, asrChars.Count, (i, j) => userChars[i].Ch == asrChars[j].Ch ? 2 : -1);
        foreach (var (i, j) in pairs)
        {
            var unit = units[userChars[i].Unit];
            var a = asrChars[j];
            unit.Start = unit.Start is { } s0 ? Math.Min(s0, a.Start) : a.Start;
            unit.End = unit.End is { } e0 ? Math.Max(e0, a.End) : a.End;
            if (unit.AsrWord < 0) unit.AsrWord = a.Word;
        }

        return userChars.Count == 0 ? 0 : (double)pairs.Count / userChars.Count;
    }

    /// <summary>Gộp các grapheme liên tiếp cùng một từ ASR thành một cụm tô; grapheme không khớp dính vào cụm trước (đầu dòng thì cụm sau).</summary>
    private static List<Unit> MergeClusters(List<Unit> units)
    {
        var result = new List<Unit>();
        foreach (var u in units)
        {
            var last = result.Count > 0 && result[^1].Line == u.Line ? result[^1] : null;
            if (last is not null && (!u.Matched || !last.Matched || u.AsrWord == last.AsrWord))
            {
                last.Text += u.Text;
                last.Weight += u.Weight;
                if (u.Start is { } s) last.Start = last.Start is { } ls ? Math.Min(ls, s) : s;
                if (u.End is { } e) last.End = last.End is { } le ? Math.Max(le, e) : e;
                if (!last.Matched && u.Matched) last.AsrWord = u.AsrWord;
                continue;
            }

            result.Add(u);
        }

        return result;
    }

    /// <summary>
    /// Điền mốc cho đơn vị chưa khớp. Mỗi chuỗi chưa khớp nằm giữa hai mốc A (hết từ trước) và B (đầu từ sau): đủ chỗ thì đặt theo độ dài
    /// tự nhiên (đầu dòng thì dồn về sát B để không kéo qua đoạn nhạc dạo), thiếu chỗ thì co cho vừa. Không khớp được gì thì rải đều lên vùng có tiếng.
    /// </summary>
    private static void Interpolate(List<Unit> units, List<WordTiming> words, double duration, bool spaced)
    {
        double Nominal(Unit u) => spaced ? Math.Clamp(0.12 + 0.08 * u.Weight, 0.2, 0.9) : Math.Clamp(0.28 * u.Weight, 0.2, 1.2);
        var speechStart = words.Count > 0 ? words[0].Start.TotalSeconds : 0;
        var speechEnd = words.Count > 0 ? words.Max(w => w.End).TotalSeconds : Math.Max(duration, 1);

        if (units.All(u => u.Start is null))
        {
            var total = units.Sum(u => (double)u.Weight);
            var cursor = speechStart;
            foreach (var u in units)
            {
                var d = (speechEnd - speechStart) * u.Weight / total;
                u.Start = cursor;
                u.End = cursor + d;
                cursor += d;
            }

            return;
        }

        var i = 0;
        while (i < units.Count)
        {
            if (units[i].Start is not null) { i++; continue; }
            var j = i;
            while (j < units.Count && units[j].Start is null) j++;
            var a = i > 0 ? units[i - 1].End!.Value : Math.Min(speechStart, units[j].Start!.Value);
            var b = j < units.Count ? units[j].Start!.Value : Math.Max(speechEnd, a + 0.5);
            var run = units.GetRange(i, j - i);
            var nominal = run.Sum(Nominal);
            var gap = Math.Max(0, b - a);
            var scale = nominal > gap ? gap / nominal : 1;
            var cursor = nominal <= gap && (i == 0 || run[0].LineStart) ? b - nominal : a;
            foreach (var u in run)
            {
                var d = Nominal(u) * scale;
                u.Start = cursor;
                u.End = cursor + d;
                cursor += d;
            }

            i = j;
        }

        // Mốc khớp có thể chồng nhẹ (một từ ASR khớp hai đơn vị liền nhau): giữ thứ tự tăng dần.
        for (var k = 1; k < units.Count; k++)
        {
            if (units[k].Start < units[k - 1].Start) units[k].Start = units[k - 1].Start;
            if (units[k].End < units[k].Start) units[k].End = units[k].Start;
        }
    }

    /// <summary>Needleman-Wunsch: điểm theo hàng (bộ nhớ O(m)), truy vết 1 byte/ô. Trả các cặp khớp có điểm dương.</summary>
    private static List<(int I, int J)> Align(int n, int m, Func<int, int, double> score)
    {
        if (n == 0 || m == 0) return [];
        if ((long)(n + 1) * (m + 1) > MaxCells)
            throw new InvalidOperationException("Lời bài hát quá dài để khớp tự động. Hãy cắt bớt lời hoặc chia bài thành nhiều phần.");
        const double gap = -1;
        var trace = new byte[(n + 1) * (m + 1)];
        var prev = new double[m + 1];
        var cur = new double[m + 1];
        for (var j = 1; j <= m; j++) { prev[j] = gap * j; trace[j] = 2; }
        for (var i = 1; i <= n; i++)
        {
            cur[0] = gap * i;
            trace[i * (m + 1)] = 1;
            for (var j = 1; j <= m; j++)
            {
                var diag = prev[j - 1] + score(i - 1, j - 1);
                var up = prev[j] + gap;
                var left = cur[j - 1] + gap;
                if (diag >= up && diag >= left) { cur[j] = diag; trace[i * (m + 1) + j] = 0; }
                else if (up >= left) { cur[j] = up; trace[i * (m + 1) + j] = 1; }
                else { cur[j] = left; trace[i * (m + 1) + j] = 2; }
            }

            (prev, cur) = (cur, prev);
        }

        var pairs = new List<(int, int)>();
        int x = n, y = m;
        while (x > 0 && y > 0)
        {
            switch (trace[x * (m + 1) + y])
            {
                case 0:
                    if (score(x - 1, y - 1) > 0) pairs.Add((x - 1, y - 1));
                    x--; y--;
                    break;
                case 1: x--; break;
                default: y--; break;
            }
        }

        pairs.Reverse();
        return pairs;
    }

    /// <summary>NFC, chữ thường, bỏ dấu câu/khoảng trắng; giữ dấu ghép (thanh điệu Việt, nguyên âm Thái/Khmer) vì chúng là một phần của chữ.</summary>
    internal static string Normalize(string text)
    {
        var sb = new StringBuilder();
        foreach (var ch in text.Normalize(NormalizationForm.FormC).ToLowerInvariant())
            if (char.IsLetterOrDigit(ch) || CharUnicodeInfo.GetUnicodeCategory(ch) is UnicodeCategory.NonSpacingMark or UnicodeCategory.SpacingCombiningMark)
                sb.Append(ch);
        return sb.ToString();
    }

    private static int Levenshtein(string a, string b)
    {
        var row = new int[b.Length + 1];
        for (var j = 0; j <= b.Length; j++) row[j] = j;
        for (var i = 1; i <= a.Length; i++)
        {
            var diag = row[0];
            row[0] = i;
            for (var j = 1; j <= b.Length; j++)
            {
                var up = row[j];
                row[j] = Math.Min(Math.Min(row[j] + 1, row[j - 1] + 1), diag + (a[i - 1] == b[j - 1] ? 0 : 1));
                diag = up;
            }
        }

        return row[b.Length];
    }
}
