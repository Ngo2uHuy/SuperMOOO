using System.Globalization;
using System.Text;

namespace SuperMOOO.AI.Asr;

/// <summary>
/// Câu Whisper hay bịa trên đoạn nhạc/im lặng (học từ lời kết video và phụ đề cộng đồng). Đo trên track giọng tách từ bài hát tiếng Việt:
/// "Hãy subscribe cho kênh Ghiền Mì Gõ…" có avg_logprob -0,09, no_speech 0 nên ngưỡng xác suất không bắt được, phải lọc theo chữ.
/// </summary>
public static class AsrHallucinations
{
    private static readonly string[] Phrases =
    [
        "subscribe", "dang ky kenh", "dang ki kenh", "ghien mi go", "hay like", "like va share", "like share", "bam chuong",
        "cam on cac ban da xem", "cam on cac ban da theo doi", "cam on cac ban da lang nghe", "hen gap lai cac ban", "hen gap lai o",
        "thanks for watching", "thank you for watching", "thank you so much for watching", "please subscribe", "la la school",
        "phu de boi", "phu de duoc", "subtitles by", "subtitled by", "amara.org", "transcribed by",
        "字幕", "订阅", "訂閱", "点赞", "點贊", "ご視聴ありがとうございました", "チャンネル登録", "시청해주셔서", "구독", "좋아요"
    ];

    public static bool IsHallucination(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return false;
        var folded = Fold(text);
        return Phrases.Any(folded.Contains);
    }

    /// <summary>Bỏ dấu tiếng Việt (đ → d), chữ thường, gộp khoảng trắng: Whisper viết "đăng ký"/"đăng kí", có/không dấu đều bắt được.</summary>
    private static string Fold(string text)
    {
        var sb = new StringBuilder(text.Length);
        var latin = false;
        foreach (var ch in text.Normalize(NormalizationForm.FormD).ToLowerInvariant())
        {
            // Chỉ bỏ dấu ghép của chữ Latin: dấu của kana (゛) là một phần của chữ.
            if (CharUnicodeInfo.GetUnicodeCategory(ch) == UnicodeCategory.NonSpacingMark) { if (latin) continue; }
            else latin = ch < '\u0250';
            var c = ch == 'đ' ? 'd' : ch;
            if (char.IsWhiteSpace(c)) { if (sb.Length > 0 && sb[^1] != ' ') sb.Append(' '); }
            else sb.Append(c);
        }

        return sb.ToString().Normalize(NormalizationForm.FormC);
    }
}
