using System.Collections.Concurrent;
using Windows.Data.Text;

namespace SuperMOOO.Media.Subtitles;

/// <summary>
/// Tách "từ" cho chữ viết liền (th, km, lo, my, ja, zh) bằng Windows.Data.Text.WordsSegmenter có sẵn trong WinRT, dùng cho tô karaoke và ngắt dòng phụ đề.
/// Máy không có quy tắc riêng cho ngôn ngữ thì ResolvedLanguage = "und" và Windows tách theo UAX#29 (thực tế là từng cụm ký tự); khi đó
/// <see cref="HasDictionary"/> = false để nơi gọi tự gộp tiếp (vd. theo từ ASR).
/// </summary>
public static class TextSegmenter
{
    private static readonly ConcurrentDictionary<string, WordsSegmenter?> Cache = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Windows có quy tắc tách từ riêng cho ngôn ngữ này (không phải "und").</summary>
    public static bool HasDictionary(string language) => Segmenter(language) is { } s && s.ResolvedLanguage != "und";

    /// <summary>
    /// Các đoạn nối lại đúng bằng <paramref name="text"/>: khoảng trắng/dấu câu mà WordsSegmenter bỏ qua dính vào từ trước (đầu chuỗi thì từ sau).
    /// Không cắt giữa chân phụ âm Khmer (U+17D2) / virama Miến (U+1039) / Tai Tham (U+1A60) và ký tự sau, không để dấu ghép đứng đầu đoạn:
    /// libass dựng chữ ghép theo từng đoạn thẻ nên cắt ở đó làm vỡ chữ.
    /// </summary>
    public static IReadOnlyList<string> Words(string text, string language)
    {
        if (string.IsNullOrEmpty(text)) return [];
        var pieces = new List<string>();
        var cursor = 0;
        var lead = "";
        foreach (var t in Segmenter(language)?.GetTokens(text) ?? [])
        {
            var start = (int)t.SourceTextSegment.StartPosition;
            var length = (int)t.SourceTextSegment.Length;
            if (start < cursor || start + length > text.Length || length == 0) continue;
            var gap = text[cursor..start];
            if (pieces.Count > 0) pieces[^1] += gap;
            else lead = gap;
            pieces.Add(pieces.Count == 0 ? lead + text.Substring(start, length) : text.Substring(start, length));
            cursor = start + length;
        }

        if (pieces.Count == 0) pieces.AddRange(Graphemes(text));
        else if (cursor < text.Length) pieces[^1] += text[cursor..];

        // Ghép theo quy tắc chữ ghép ở trên.
        for (var i = pieces.Count - 1; i > 0; i--)
            if (pieces[i - 1][^1] is '្' or '္' or '᩠' || CharUnicodeInfo.GetUnicodeCategory(pieces[i][0])
                    is UnicodeCategory.NonSpacingMark or UnicodeCategory.SpacingCombiningMark or UnicodeCategory.EnclosingMark)
            {
                pieces[i - 1] += pieces[i];
                pieces.RemoveAt(i);
            }

        return pieces;
    }

    private static IEnumerable<string> Graphemes(string text)
    {
        var e = StringInfo.GetTextElementEnumerator(text);
        while (e.MoveNext()) yield return (string)e.Current;
    }

    private static WordsSegmenter? Segmenter(string language) => Cache.GetOrAdd(Tag(language), tag =>
    {
        try { return new WordsSegmenter(tag); }
        catch (Exception e) when (e is ArgumentException or System.Runtime.InteropServices.COMException) { return null; }
    });

    // WinRT cần tag BCP-47 có script cho tiếng Trung để chọn đúng quy tắc (nếu máy có).
    private static string Tag(string language) => language.ToLowerInvariant() switch
    {
        "zh-tw" or "zh-hk" or "yue" => "zh-Hant",
        "zh" or "zh-cn" => "zh-Hans",
        var l => l
    };
}
