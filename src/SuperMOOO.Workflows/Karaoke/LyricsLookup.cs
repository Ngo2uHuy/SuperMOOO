using System.Net;
using System.Text;
using System.Text.RegularExpressions;
using Microsoft.Extensions.Logging;

namespace SuperMOOO.Workflows.Karaoke;

/// <summary>Lời bài hát tìm được trên mạng. Starts (giây, cùng số phần tử với Lines) chỉ có khi nguồn có lời đồng bộ (LRC).</summary>
public sealed record OnlineLyrics(long Id, string Track, string Artist, double Duration, IReadOnlyList<string> Lines, IReadOnlyList<double>? Starts);

/// <summary>Tên bài đoán từ metadata/tiêu đề; Artist null khi không biết.</summary>
public sealed record SongGuess(string Track, string? Artist);

/// <summary>
/// Tra lời trên LRCLIB (lrclib.net, API mở, không cần key). Chỉ gửi tên bài, nghệ sĩ và thời lượng. Lỗi mạng/hết giờ trả null để bước karaoke
/// dùng nguồn lời khác; kết quả luôn phải được kiểm lại với chữ ASR trước khi dùng (có thể trùng tên khác bài).
/// </summary>
[Service]
public sealed partial class LrcLibClient(IHttpClientProvider http, ILogger<LrcLibClient> log)
{
    private const string Api = "https://lrclib.net/api/";
    private static readonly TimeSpan Budget = TimeSpan.FromSeconds(8);

    public async Task<IReadOnlyList<OnlineLyrics>?> FindAsync(IReadOnlyList<SongGuess> guesses, double duration, CancellationToken ct)
    {
        if (guesses.Count == 0) return [];
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cts.CancelAfter(Budget);
        var found = new Dictionary<long, (double Score, OnlineLyrics Lyrics)>();
        var dur = ((int)Math.Round(duration)).ToString(CultureInfo.InvariantCulture);
        try
        {
            foreach (var g in guesses.Take(3))
            {
                if (g.Artist is { } artist)
                {
                    Add(g, await GetAsync($"get?track_name={Q(g.Track)}&artist_name={Q(artist)}&duration={dur}", cts.Token));
                    if (Good()) break;
                    Add(g, await GetAsync($"search?track_name={Q(g.Track)}&artist_name={Q(artist)}", cts.Token));
                    if (Good()) break;
                }

                Add(g, await GetAsync($"search?q={Q(g.Track)}", cts.Token));
                if (Good()) break;
            }
        }
        catch (Exception ex) when (ex is HttpRequestException or JsonException || ex is OperationCanceledException && !ct.IsCancellationRequested)
        {
            log.LogWarning("Tra LRCLIB lỗi: {Message}", ex.Message);
            if (found.Count == 0) return null;
        }

        return found.Values.OrderByDescending(v => v.Score).Select(v => v.Lyrics).Take(3).ToList();

        bool Good() => found.Values.Any(v => v.Score >= 3.5);

        void Add(SongGuess g, JsonElement? json)
        {
            if (json is not { } root) return;
            foreach (var item in root.ValueKind == JsonValueKind.Array ? root.EnumerateArray().Take(20) : Enumerable.Repeat(root, 1))
            {
                if (Parse(item) is not { } lyrics) continue;
                var score = Score(g, lyrics, duration);
                if (score is { } s && (!found.TryGetValue(lyrics.Id, out var old) || old.Score < s)) found[lyrics.Id] = (s, lyrics);
            }
        }
    }

    private async Task<JsonElement?> GetAsync(string path, CancellationToken ct)
    {
        using var request = new HttpRequestMessage(HttpMethod.Get, Api + path);
        // User-Agent chung theo yêu cầu của LRCLIB, không kèm thông tin người dùng.
        request.Headers.UserAgent.ParseAdd("SuperMOOO-Karaoke/1.0");
        using var response = await http.Get("lrclib").SendAsync(request, ct);
        if (response.StatusCode == HttpStatusCode.NotFound) return null;
        response.EnsureSuccessStatusCode();
        await using var stream = await response.Content.ReadAsStreamAsync(ct);
        using var doc = await JsonDocument.ParseAsync(stream, cancellationToken: ct);
        return doc.RootElement.Clone();
    }

    private static string Q(string text) => Uri.EscapeDataString(text);

    private static OnlineLyrics? Parse(JsonElement item)
    {
        if (item.ValueKind != JsonValueKind.Object || !item.TryGetProperty("id", out var id) || id.ValueKind != JsonValueKind.Number) return null;
        if (item.TryGetProperty("instrumental", out var inst) && inst.ValueKind == JsonValueKind.True) return null;
        string Str(string name) => item.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString() ?? "" : "";
        var duration = item.TryGetProperty("duration", out var d) && d.ValueKind == JsonValueKind.Number ? d.GetDouble() : 0;
        var (lines, starts) = ParseLrc(Str("syncedLyrics"));
        if (lines.Count == 0)
        {
            lines = CleanLines(Str("plainLyrics").Replace("\r\n", "\n").Split('\n'));
            starts = null;
        }

        return lines.Count == 0 ? null : new OnlineLyrics(id.GetInt64(), Str("trackName"), Str("artistName"), duration, lines, starts);
    }

    [GeneratedRegex(@"^\s*((?:\[\d{1,3}:\d{1,2}(?:[.:]\d{1,3})?\])+)(.*)$")]
    private static partial Regex LrcLine();
    [GeneratedRegex(@"\[(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)\]")]
    private static partial Regex LrcStamp();
    [GeneratedRegex(@"<\d{1,3}:\d{1,2}(?:[.:]\d{1,3})?>")]
    private static partial Regex LrcWordStamp();
    [GeneratedRegex(@"^\s*[\[(].*[\])]\s*$")]
    private static partial Regex NoteLine();

    /// <summary>LRC → (dòng, mốc đầu dòng) tăng dần; bỏ dòng trống (đánh dấu nhạc dạo) và thẻ mốc từng từ.</summary>
    internal static (List<string> Lines, List<double>? Starts) ParseLrc(string lrc)
    {
        var rows = new List<(double Start, string Text)>();
        foreach (var raw in lrc.Replace("\r\n", "\n").Split('\n'))
        {
            var m = LrcLine().Match(raw);
            if (!m.Success) continue;
            var text = LrcWordStamp().Replace(m.Groups[2].Value, "").Trim();
            if (CleanLines([text]).Count == 0) continue;
            foreach (Match s in LrcStamp().Matches(m.Groups[1].Value))
                rows.Add((int.Parse(s.Groups[1].Value, CultureInfo.InvariantCulture) * 60
                          + double.Parse(s.Groups[2].Value.Replace(':', '.'), CultureInfo.InvariantCulture), text));
        }

        rows.Sort((a, b) => a.Start.CompareTo(b.Start));
        return ([.. rows.Select(r => r.Text)], rows.Count == 0 ? null : [.. rows.Select(r => r.Start)]);
    }

    /// <summary>Bỏ dòng trống, ghi chú kiểu "[Điệp khúc]", "(x2)" và ký hiệu nhạc.</summary>
    internal static List<string> CleanLines(IEnumerable<string> lines) =>
        lines.Select(l => l.Trim().Trim('♪', '♫', ' ')).Where(l => l.Length > 0 && !NoteLine().IsMatch(l) && l.Any(char.IsLetter)).ToList();

    /// <summary>Điểm khớp (null = khác bài): tên bài nặng nhất, rồi nghệ sĩ, độ lệch thời lượng (≤ 5 s ưu tiên; bản MV thường dài hơn bản audio), có LRC cộng thêm.</summary>
    private static double? Score(SongGuess g, OnlineLyrics l, double duration)
    {
        var name = Similarity(g.Track, l.Track);
        if (name < 0.75) return null;
        var artist = g.Artist is null ? 0.5 : Similarity(g.Artist, l.Artist);
        var dd = duration > 0 && l.Duration > 0 ? Math.Abs(duration - l.Duration) : -1;
        var time = dd < 0 ? 0.3 : dd <= 5 ? 1 : dd <= 15 ? 0.4 : -0.5;
        return 2 * name + artist + time + (l.Starts is null ? 0 : 0.3);
    }

    /// <summary>1 = trùng (hoặc chứa trọn, vd. nghệ sĩ "A, B" chứa "A"); còn lại theo khoảng cách sửa chữ, không phân biệt dấu.</summary>
    internal static double Similarity(string a, string b)
    {
        var x = SongTitle.Fold(a);
        var y = SongTitle.Fold(b);
        if (x.Length == 0 || y.Length == 0) return 0;
        if (x == y || $" {y} ".Contains($" {x} ") || $" {x} ".Contains($" {y} ")) return 1;
        var row = new int[y.Length + 1];
        for (var j = 0; j <= y.Length; j++) row[j] = j;
        for (var i = 1; i <= x.Length; i++)
        {
            var diag = row[0];
            row[0] = i;
            for (var j = 1; j <= y.Length; j++)
            {
                var up = row[j];
                row[j] = Math.Min(Math.Min(row[j] + 1, row[j - 1] + 1), diag + (x[i - 1] == y[j - 1] ? 0 : 1));
                diag = up;
            }
        }

        return 1 - (double)row[y.Length] / Math.Max(x.Length, y.Length);
    }
}

/// <summary>Khối lời bài hát trong mô tả video: chuỗi dài nhất các dòng ngắn liên tiếp (dòng trống giữa các đoạn vẫn tính), bỏ link, hashtag, credit.</summary>
public static class DescriptionLyrics
{
    private const int MinLines = 6;

    public static List<string> Extract(string? description)
    {
        if (string.IsNullOrWhiteSpace(description)) return [];
        List<string> best = [], current = [];
        var blanks = 0;
        foreach (var raw in description.Replace("\r\n", "\n").Split('\n'))
        {
            var line = raw.Trim();
            if (line.Length == 0) { if (++blanks > 2) Close(); continue; }
            blanks = 0;
            var words = line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries).Length;
            var lyric = words is >= 1 and <= 14 && line.Length <= 90 && line.Any(char.IsLetter)
                        && line.IndexOfAny([':', '#', '@', '©', '℗', '►', '▶', '→', '|']) < 0
                        && !line.Contains("http", StringComparison.OrdinalIgnoreCase) && !line.Contains("www.", StringComparison.OrdinalIgnoreCase);
            if (lyric) current.Add(line);
            else Close();
        }

        Close();
        return best.Count >= MinLines ? LrcLibClient.CleanLines(best) : [];

        void Close()
        {
            if (current.Count > best.Count) best = current;
            current = [];
            blanks = 0;
        }
    }
}

/// <summary>Đoán tên bài/nghệ sĩ từ metadata yt-dlp hoặc tiêu đề video/tên file.</summary>
public static partial class SongTitle
{
    [GeneratedRegex(@"\([^)]*\)|\[[^\]]*\]|【[^】]*】|「[^」]*」|『[^』]*』|""[^""]*""(?=\s*$)")]
    private static partial Regex Brackets();
    [GeneratedRegex(@"\b(official|music video|lyrics?|lyric video|video|audio|m/?v|4k|hd|karaoke|visualizer|live|teaser)\b", RegexOptions.IgnoreCase)]
    private static partial Regex Noise();
    [GeneratedRegex(@"\s+[-–—]\s+")]
    private static partial Regex Dash();
    [GeneratedRegex(@"\s*(-\s*topic|official|vevo|channel|music|entertainment)\s*$", RegexOptions.IgnoreCase)]
    private static partial Regex UploaderNoise();

    public static List<SongGuess> Guesses(string? title, string? track, string? artist, string? uploader)
    {
        var result = new List<SongGuess>();
        var by = Clean(artist) is { Length: > 0 } a ? a : null;
        var channel = uploader is { Length: > 0 } ? UploaderNoise().Replace(uploader.Normalize(NormalizationForm.FormKC), "").Trim() : null;
        if (Clean(track) is { Length: > 0 } t) result.Add(new SongGuess(t, by ?? channel));
        if (!string.IsNullOrWhiteSpace(title))
        {
            var head = title.Normalize(NormalizationForm.FormKC).Split(['|', '•'], 2)[0];
            var parts = Dash().Split(Clean(head)).Select(p => p.Trim()).Where(p => p.Length > 0).ToList();
            if (parts.Count >= 2)
            {
                // Tiêu đề Việt thường "Tên bài - Nghệ sĩ", tiêu đề quốc tế thường "Nghệ sĩ - Tên bài": thử cả hai, điểm tên/nghệ sĩ sẽ chọn.
                result.Add(new SongGuess(parts[0], parts[1]));
                result.Add(new SongGuess(parts[1], parts[0]));
            }
            else if (parts.Count == 1) result.Add(new SongGuess(parts[0], by ?? (string.IsNullOrEmpty(channel) ? null : channel)));
        }

        return result.Where(g => g.Track.Length > 0).DistinctBy(g => (Fold(g.Track), Fold(g.Artist ?? ""))).ToList();
    }

    private static string Clean(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return "";
        var t = Brackets().Replace(text.Normalize(NormalizationForm.FormKC), " ");
        t = Noise().Replace(t, " ").Replace('"', ' ').Replace('“', ' ').Replace('”', ' ');
        return string.Join(' ', t.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries)).Trim(' ', '-', '–', ':', ',');
    }

    /// <summary>Chữ thường, bỏ dấu Latin (đ → d) và ký tự không phải chữ/số; dùng so tên bài.</summary>
    public static string Fold(string text)
    {
        var sb = new StringBuilder(text.Length);
        foreach (var ch in text.Normalize(NormalizationForm.FormD).ToLowerInvariant())
        {
            var cat = CharUnicodeInfo.GetUnicodeCategory(ch);
            if (cat == UnicodeCategory.NonSpacingMark) continue;
            var c = ch == 'đ' ? 'd' : ch;
            if (char.IsLetterOrDigit(c)) sb.Append(c);
            else if (sb.Length > 0 && sb[^1] != ' ') sb.Append(' ');
        }

        return sb.ToString().Trim();
    }
}
