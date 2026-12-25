using System.Text;
using SuperMOOO.AI.Llm;

namespace SuperMOOO.Workflows.Karaoke;

/// <summary>Một dòng lời sau khi AI sửa chính tả; Changes dạng "cũ → mới" để bảng duyệt tô nổi.</summary>
public sealed record SpellFixedLine(string Text, IReadOnlyList<string> Changes);

/// <summary>
/// Nhờ LLM sửa từ Whisper nghe nhầm theo ngữ cảnh bài hát. Số dòng và số từ mỗi dòng phải giữ nguyên (mốc từng từ còn dùng được):
/// dòng lệch số từ thì giữ chữ ASR, kết quả lệch số dòng thì bỏ cả lượt.
/// </summary>
public static class LyricsSpellFixer
{
    public static readonly TimeSpan Timeout = TimeSpan.FromSeconds(90);

    public static async Task<IReadOnlyList<SpellFixedLine>> FixAsync(ILlmProvider provider, string? model, string title, string? artist, string language,
        IReadOnlyList<string> lines, CancellationToken ct)
    {
        var system = "Bạn là biên tập viên lời bài hát. Lời dưới đây do máy nhận diện giọng hát nên có từ nghe nhầm. " +
            "Chỉ sửa lỗi chính tả và từ nghe nhầm dựa trên ngữ cảnh bài hát. GIỮ NGUYÊN số dòng và số từ của mỗi dòng. " +
            "Không thêm câu, không bỏ câu, không gộp/tách dòng, không dịch, không đổi ngôn ngữ, không thêm dấu câu mới. " +
            "Dòng nào đã đúng thì giữ nguyên. Trả về JSON dạng {\"lines\":[\"dòng 1\",\"dòng 2\",...]} đúng bằng số dòng đầu vào, không đánh số, không giải thích.";
        var user = new StringBuilder($"Tên bài: {title}\n");
        if (!string.IsNullOrWhiteSpace(artist)) user.Append($"Nghệ sĩ: {artist}\n");
        user.Append($"Ngôn ngữ: {language}\nSố dòng: {lines.Count}\n\nLời (mỗi dòng có số thứ tự):\n");
        for (var i = 0; i < lines.Count; i++) user.Append(i + 1).Append(". ").Append(lines[i]).Append('\n');

        using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cts.CancelAfter(Timeout);
        var result = await provider.CompleteAsync(new LlmRequest([new(ChatRole.System, system), new(ChatRole.User, user.ToString())],
            Model: model, MaxTokens: 8192, Temperature: 0.2, JsonOutput: true), cts.Token);
        var returned = Parse(result.Text);
        if (returned is null || returned.Count != lines.Count)
            throw new InvalidDataException($"AI trả {returned?.Count ?? 0} dòng cho {lines.Count} dòng lời: bỏ qua kết quả.");
        var spaced = LyricAligner.IsSpaced(language);
        return [.. lines.Select((original, i) => Compare(original, returned[i].Trim(), spaced))];
    }

    private static List<string>? Parse(string text)
    {
        var s = text.Trim();
        var start = s.IndexOfAny(['{', '[']);
        var end = s.LastIndexOfAny(['}', ']']);
        if (start < 0 || end <= start) return null;
        try
        {
            using var doc = JsonDocument.Parse(s[start..(end + 1)]);
            var array = doc.RootElement.ValueKind == JsonValueKind.Array ? doc.RootElement
                : doc.RootElement.TryGetProperty("lines", out var l) && l.ValueKind == JsonValueKind.Array ? l : default;
            if (array.ValueKind != JsonValueKind.Array) return null;
            return [.. array.EnumerateArray().Select(x => x.ValueKind == JsonValueKind.String ? x.GetString() ?? "" : x.ToString())];
        }
        catch (JsonException)
        {
            return null;
        }
    }

    private static SpellFixedLine Compare(string original, string fixedText, bool spaced)
    {
        var keep = new SpellFixedLine(original, []);
        if (fixedText.Length == 0 || fixedText == original) return keep;
        // Ngôn ngữ viết liền không có khoảng trắng giữa từ: so từng ký tự (không tính khoảng trắng).
        var a = Tokens(original, spaced);
        var b = Tokens(fixedText, spaced);
        if (a.Count != b.Count) return keep;
        var changes = new List<string>();
        for (var i = 0; i < a.Count; i++)
            if (a[i] != b[i]) changes.Add($"{a[i]} → {b[i]}");
        return changes.Count == 0 ? keep : new SpellFixedLine(fixedText, changes);
    }

    private static List<string> Tokens(string line, bool spaced) => spaced
        ? [.. line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries)]
        : [.. line.Where(c => !char.IsWhiteSpace(c)).Select(c => c.ToString())];
}
