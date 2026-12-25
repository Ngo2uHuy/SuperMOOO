using System.Text;
using System.Text.RegularExpressions;

namespace SuperMOOO.Core.Models;

/// <summary>
/// Thẻ cảm xúc/âm thanh trong kịch bản ([cười], [thở dài], [laugh]…) đổi sang cú pháp gốc của từng model audio.cpp, model không hiểu thì bỏ.
/// Bảng dưới chỉ giữ thẻ đã thử trên v0.9.8 là có tác dụng: VieNeu/Qwen3/Breeze/Supertonic đọc thẻ thành chữ hoặc bỏ qua nên bỏ hết;
/// thẻ lạ với CosyVoice3/Irodori cũng bị đọc thành chữ ("[laugh]" → "拉伏"). Thẻ không có trong bảng giữ nguyên (có thể là chữ thật, vd "[1]").
/// </summary>
public static partial class SpeechTags
{
    public enum Kind { Laugh, Giggle, Sigh, Breath, Cough, ClearThroat, Surprise, Hmm }

    private static readonly Dictionary<string, Kind> Aliases = new(StringComparer.OrdinalIgnoreCase)
    {
        ["cười"] = Kind.Laugh, ["laugh"] = Kind.Laugh, ["laughter"] = Kind.Laugh, ["haha"] = Kind.Laugh,
        ["cười khúc khích"] = Kind.Giggle, ["cười khẽ"] = Kind.Giggle, ["giggle"] = Kind.Giggle, ["chuckle"] = Kind.Giggle,
        ["thở dài"] = Kind.Sigh, ["sigh"] = Kind.Sigh,
        ["thở"] = Kind.Breath, ["hít thở"] = Kind.Breath, ["breath"] = Kind.Breath,
        ["ho"] = Kind.Cough, ["cough"] = Kind.Cough,
        ["hắng giọng"] = Kind.ClearThroat, ["clear throat"] = Kind.ClearThroat, ["clear_throat"] = Kind.ClearThroat,
        ["ngạc nhiên"] = Kind.Surprise, ["surprised"] = Kind.Surprise, ["surprise"] = Kind.Surprise, ["surprise-ah"] = Kind.Surprise,
        ["hừm"] = Kind.Hmm, ["hmm"] = Kind.Hmm, ["dissatisfaction-hnn"] = Kind.Hmm,
    };

    private static readonly Dictionary<string, Dictionary<Kind, string>> Native = new()
    {
        ["omnivoice"] = new()
        {
            [Kind.Laugh] = "[laughter]", [Kind.Giggle] = "[laughter]", [Kind.Sigh] = "[sigh]",
            [Kind.Surprise] = "[surprise-ah]", [Kind.Hmm] = "[dissatisfaction-hnn]"
        },
        ["cosyvoice3"] = new() { [Kind.Laugh] = "[laughter]", [Kind.Giggle] = "[laughter]", [Kind.Sigh] = "[sigh]", [Kind.Breath] = "[breath]" },
        ["chatterbox"] = new()
        {
            [Kind.Laugh] = "[laughter]", [Kind.Giggle] = "[giggle]", [Kind.Sigh] = "[sigh]",
            [Kind.ClearThroat] = "[clear_throat]", [Kind.Cough] = "[cough]"
        },
        ["irodori"] = new() { [Kind.Laugh] = "🤭", [Kind.Giggle] = "🤭", [Kind.Cough] = "🤧", [Kind.Breath] = "🌬️" },
    };

    [GeneratedRegex(@"\[\s*([^\[\]\d]{1,24}?)\s*\]")]
    private static partial Regex Tag();

    // Thẻ nghỉ chỉ có tác dụng khi kịch bản đi qua SplitSpeech; tới được đây (đọc một câu lẻ) thì bỏ để không bị đọc thành chữ.
    [GeneratedRegex(@"\[\s*(?:nghỉ|nghi|pause)\s+\d+(?:[.,]\d+)?\s*(?:ms|s)?\s*\]", RegexOptions.IgnoreCase)]
    private static partial Regex PauseTag();

    [GeneratedRegex(@"\s{2,}")]
    private static partial Regex Spaces();

    // Chỉ dọn khoảng trắng ngang để không nuốt xuống dòng (ranh giới đoạn) của kịch bản.
    [GeneratedRegex(@"[ \t]{2,}")]
    private static partial Regex HorizontalSpaces();

    [GeneratedRegex(@"[ \t]+(?=[,.!?;:…。！？，])")]
    private static partial Regex SpaceBeforePunctuation();

    /// <summary>Văn bản gửi cho model: thẻ đã biết đổi sang cú pháp gốc của family (vieneu, omnivoice, cosyvoice3…) hoặc bỏ.</summary>
    public static string Render(string text, string? family)
    {
        var map = family is not null && Native.TryGetValue(family, out var m) ? m : null;
        return Replace(text, kind => map is not null && map.TryGetValue(kind, out var native) ? native : "");
    }

    /// <summary>Bỏ mọi thẻ đã biết: phụ đề, đếm chữ, provider không phải audio.cpp.</summary>
    public static string Strip(string text) => Replace(text, _ => "");

    private static string Replace(string text, Func<Kind, string> render)
    {
        if (text.IndexOf('[') < 0) return text;
        var changed = false;
        var replaced = Tag().Replace(PauseTag().Replace(text, _ => { changed = true; return " "; }), match =>
        {
            if (!Aliases.TryGetValue(Spaces().Replace(match.Groups[1].Value.Normalize(NormalizationForm.FormC), " "), out var kind)) return match.Value;
            changed = true;
            return " " + render(kind) + " ";
        });
        return changed ? SpaceBeforePunctuation().Replace(HorizontalSpaces().Replace(replaced, " "), "").Trim() : text;
    }
}
