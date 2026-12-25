namespace SuperMOOO.Media.Subtitles;

/// <summary>
/// Ngắt dòng phụ đề cho chữ viết liền (th, lo, km, my, ja, zh): không có dấu cách giữa từ nên tách theo khoảng trắng không ngắt được
/// hoặc cắt giữa chữ ghép. Đơn vị ngắt lấy từ <see cref="TextSegmenter.Words"/>; độ dài tính theo độ rộng hiển thị.
/// </summary>
public static class SubtitleWrap
{
    /// <summary>Đa số ký tự chữ là Thái/Lào/Khmer/Miến/CJK/kana (đoán ngôn ngữ khi nơi gọi không có mã).</summary>
    public static string? GuessLanguage(string text)
    {
        int th = 0, lo = 0, km = 0, my = 0, ja = 0, zh = 0, other = 0;
        foreach (var ch in text)
        {
            if (!char.IsLetter(ch)) continue;
            if (ch is >= '฀' and <= '๿') th++;
            else if (ch is >= '຀' and <= '໿') lo++;
            else if (ch is >= 'ក' and <= '៿') km++;
            else if (ch is >= 'က' and <= '႟') my++;
            else if (ch is >= '぀' and <= 'ヿ') ja++;
            else if (ch is >= '一' and <= '鿿' or >= '㐀' and <= '䶿') zh++;
            else other++;
        }

        var best = new[] { (th, "th"), (lo, "lo"), (km, "km"), (my, "my"), (ja + (ja > 0 ? zh : 0), "ja"), (zh, "zh") }.MaxBy(x => x.Item1);
        return best.Item1 > other ? best.Item2 : null;
    }

    /// <summary>Độ rộng hiển thị: dấu kết hợp = 0, CJK = 2, còn lại = 1.</summary>
    public static int Width(string s)
    {
        var w = 0;
        foreach (var ch in s) w += CharWidth(ch);
        return w;
    }

    public static int CharWidth(char ch) => IsCombining(ch) ? 0 : AssWriter.IsWide(ch) || ch is >= '぀' and <= 'ヿ' ? 2 : 1;

    /// <summary>Cắt ngay trước <paramref name="text"/>[<paramref name="index"/>] sẽ tách chữ ghép (dấu kết hợp, sau coeng/virama, nguyên âm Thái/Lào đứng trước, cặp surrogate).</summary>
    public static bool NoBreakBefore(string text, int index)
    {
        if (index <= 0 || index >= text.Length) return false;
        var ch = text[index];
        var prev = text[index - 1];
        return IsCombining(ch) || char.IsLowSurrogate(ch) || ch is '‌' or '‍'
            || prev is '្' or '္' or '᩠' or '‍'
            || prev is >= 'เ' and <= 'ไ' or >= 'ເ' and <= 'ໄ';
    }

    private static bool IsCombining(char ch) => CharUnicodeInfo.GetUnicodeCategory(ch)
        is UnicodeCategory.NonSpacingMark or UnicodeCategory.SpacingCombiningMark or UnicodeCategory.EnclosingMark;

    /// <summary>
    /// Chia <paramref name="text"/> thành các dòng rộng tối đa <paramref name="maxWidth"/>. Ưu tiên ngắt sau dấu câu/dấu cách khi nó nằm ở nửa sau dòng,
    /// không để dấu câu đóng đứng đầu dòng. Không có ngôn ngữ thì đoán theo khối Unicode.
    /// </summary>
    public static IReadOnlyList<string> Lines(string text, int maxWidth, string? language = null)
    {
        language ??= GuessLanguage(text) ?? "und";
        var lines = new List<string>();
        var current = new List<string>();
        var width = 0;

        void Flush(int count)
        {
            var line = string.Concat(current.Take(count)).Trim();
            if (line.Length > 0) lines.Add(line);
            current.RemoveRange(0, count);
            width = current.Sum(Width);
        }

        foreach (var piece in TextSegmenter.Words(text, language))
        {
            var w = Width(piece);
            if (current.Count > 0 && width + w > maxWidth && !StartsWithClosing(piece))
            {
                var cut = current.Count;
                var acc = 0;
                for (var i = 0; i < current.Count; i++)
                {
                    acc += Width(current[i]);
                    if (acc >= maxWidth / 2 && EndsClause(current[i])) cut = i + 1;
                }

                Flush(cut);
            }

            current.Add(piece);
            width += w;
        }

        Flush(current.Count);
        return lines;
    }

    private static bool EndsClause(string piece)
    {
        var t = piece.TrimEnd();
        return t.Length < piece.Length || t.Length > 0 && AssWriter.BreakAfter(t[^1]);
    }

    private static bool StartsWithClosing(string piece)
    {
        var t = piece.TrimStart();
        return t.Length > 0 && AssWriter.NoLineStart(t[0]);
    }
}
