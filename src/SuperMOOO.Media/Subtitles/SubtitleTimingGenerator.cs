using System.Text.RegularExpressions;

namespace SuperMOOO.Media.Subtitles;

public sealed record SpeechBlock(string Text, bool EndsParagraph);

public static partial class SubtitleTimingGenerator
{
    private const int LongChars = 60;
    private const int LineChars = 45;

    // Khối ~300 ký tự (SDK VieNeu cắt 256): đủ ngữ cảnh cho ngữ điệu liền câu, chưa dài tới mức model đọc trôi/lặp.
    private const int SpeechChars = 300;
    // Đoạn ngắn hơn ("Minh mỉm cười đáp:") đọc riêng thì vội và mất ngữ điệu dẫn: nối vào đoạn sau.
    private const int MinSpeechChars = 40;

    [GeneratedRegex(@"(?<=[.?!;。！？])\s+|\n+")]
    private static partial Regex Boundary();

    [GeneratedRegex(@"(?<=[.?!;。！？])\s+")]
    private static partial Regex Sentence();

    [GeneratedRegex(@"(?<=[,，、])\s+")]
    private static partial Regex Clause();

    [GeneratedRegex(@"\n\s*")]
    private static partial Regex Paragraph();

    /// <summary>
    /// Chia kịch bản để đọc TTS theo khối: gộp các câu trong cùng đoạn tới ~300 ký tự, câu quá dài mới tách ở dấu phẩy, không bao giờ
    /// cắt ở khoảng trắng. Đo trên giọng clone VieNeu: đọc từng câu riêng sai 44/210 từ và nghỉ cuối câu thất thường (0,29 ± 0,21 s),
    /// gộp theo đoạn sai 8/210 và nghỉ đều (0,42 ± 0,10 s). EndsParagraph để bước ghép nghỉ dài hơn giữa hai đoạn.
    /// </summary>
    public static IReadOnlyList<SpeechBlock> SplitSpeech(string text)
    {
        var result = new List<SpeechBlock>();
        var paragraphs = Paragraph().Split(text ?? "").Select(p => p.Trim()).Where(p => p.Length > 0).ToList();
        var carry = "";
        for (var p = 0; p < paragraphs.Count; p++)
        {
            var paragraph = carry.Length == 0 ? paragraphs[p] : carry + " " + paragraphs[p];
            carry = "";
            if (paragraph.Length < MinSpeechChars && p + 1 < paragraphs.Count) { carry = paragraph; continue; }

            var current = "";
            foreach (var piece in Sentence().Split(paragraph).SelectMany(Pieces))
            {
                if (current.Length > 0 && current.Length + 1 + piece.Length > SpeechChars) { result.Add(new SpeechBlock(current, false)); current = ""; }
                current = current.Length == 0 ? piece : current + " " + piece;
            }

            if (current.Length > 0) result.Add(new SpeechBlock(current, true));
        }

        return result;
    }

    private static IEnumerable<string> Pieces(string sentence)
    {
        sentence = sentence.Trim();
        if (sentence.Length <= SpeechChars) return sentence.Length == 0 ? [] : [sentence];
        var pieces = new List<string>();
        var current = "";
        foreach (var clause in Clause().Split(sentence))
        {
            if (current.Length > 0 && current.Length + 1 + clause.Length > SpeechChars) { pieces.Add(current); current = ""; }
            current = current.Length == 0 ? clause : current + " " + clause;
        }

        if (current.Length > 0) pieces.Add(current);
        return pieces;
    }

    public static IReadOnlyList<string> Split(string text)
    {
        var result = new List<string>();
        foreach (var part in Boundary().Split(text ?? ""))
        {
            var clean = part.Trim();
            if (clean.Length == 0) continue;
            if (clean.Length <= LongChars) { result.Add(clean); continue; }

            var line = new StringBuilder();
            foreach (var word in clean.Split(' ', StringSplitOptions.RemoveEmptyEntries))
            {
                if (line.Length > 0 && line.Length + word.Length + 1 > LineChars)
                {
                    result.Add(line.ToString());
                    line.Clear();
                }

                if (line.Length > 0) line.Append(' ');
                line.Append(word);
            }

            if (line.Length > 0) result.Add(line.ToString());
        }

        return result;
    }
}
