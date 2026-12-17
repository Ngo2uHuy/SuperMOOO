using System.Text.RegularExpressions;

namespace SuperMOOO.Workflows.Prompts;

public enum ScriptPromptKind { Shorts, Review, Talkshow, Whiteboard }

/// <summary>Mẫu chỉ thị do người dùng sửa (section "prompts.script"); trống = dùng mẫu mặc định trong <see cref="ScriptPromptTemplates"/>.</summary>
public sealed class ScriptPromptSettings
{
    public string Shorts { get; set; } = "";
    public string Review { get; set; } = "";
    public string Talkshow { get; set; } = "";
    public string Whiteboard { get; set; } = "";

    public string Get(ScriptPromptKind kind) => kind switch
    {
        ScriptPromptKind.Shorts => Shorts,
        ScriptPromptKind.Review => Review,
        ScriptPromptKind.Talkshow => Talkshow,
        _ => Whiteboard
    };

    public void Set(ScriptPromptKind kind, string value)
    {
        switch (kind)
        {
            case ScriptPromptKind.Shorts: Shorts = value; break;
            case ScriptPromptKind.Review: Review = value; break;
            case ScriptPromptKind.Talkshow: Talkshow = value; break;
            default: Whiteboard = value; break;
        }
    }
}

public sealed record PromptPlaceholder(string Name, string Description, string? AppendIfMissing = null);

/// <summary>Literal mà bộ đọc kết quả cần model tuân theo (vd. khoá JSON); mẫu thiếu thì nối <paramref name="Append"/>.</summary>
public sealed record PromptRequirement(string Literal, string Append);

public sealed record ScriptPromptSpec(string Default, IReadOnlyList<PromptPlaceholder> Placeholders, IReadOnlyList<PromptRequirement> Requirements);

public static partial class ScriptPromptTemplates
{
    [GeneratedRegex(@"\{([A-Za-z]+)\}")]
    private static partial Regex Token();

    private const string ShortsFormat = "Trả đúng một JSON object {\"clips\":[{\"start\":12.5,\"end\":45.0,\"title\":\"...\",\"hook\":\"...\"}]}, không giải thích.";
    private const string ReviewFormat = "Trả đúng một JSON object {\"scenes\":[\"lời bình cảnh 1\", \"lời bình cảnh 2\"]}. Chỉ trả nội dung lời bình, không giải thích.";
    private const string WhiteboardFormat =
        "Chỉ trả về MỘT đối tượng JSON hợp lệ, không markdown, không giải thích, đúng cấu trúc:\n" +
        "{\"title\": string, \"thumbnailText\": string, \"scenes\": [{\"narration\": string, \"imagePrompt\": string}], \"seo\": {\"title\": string, \"description\": string, \"tags\": string[], \"hashtags\": string[]}}";
    private const string TalkshowFormat = "Chỉ trả về đối thoại; mỗi đoạn bắt đầu đúng MC: hoặc KHÁCH:. Không tiêu đề, không markdown.";

    private static readonly Dictionary<ScriptPromptKind, ScriptPromptSpec> Specs = new()
    {
        [ScriptPromptKind.Shorts] = new(
            "Bạn là biên tập viên video ngắn (TikTok/Shorts/Reels). {niche}Từ lời thoại có mốc thời gian (giây) bên dưới, {task}. {structure}" +
            "Mốc bắt đầu/kết thúc phải trùng mốc của các câu thoại, các đoạn không chồng nhau, không vượt tổng thời lượng {duration} giây. " +
            "Với mỗi đoạn viết tiêu đề ngắn (tối đa 60 ký tự) và một câu hook gây chú ý (tối đa 80 ký tự) bằng {language}. " +
            "Chỉ dựa vào nội dung thoại, không bịa. " + ShortsFormat + "\n{transcript}",
            [
                new("transcript", "lời thoại kèm mốc giây (JSON); BẮT BUỘC", "\n{transcript}"),
                new("task", "việc cần làm (chọn N đoạn hay hoặc đoạn mở đầu hook), đã gồm số đoạn và độ dài"),
                new("niche", "gợi ý phong cách theo ngách đã chọn (có thể trống)"),
                new("structure", "cấu trúc Hook-Story-Climax-Loop (trống ở chế độ hook)"),
                new("count", "số đoạn cần chọn"),
                new("minSeconds", "độ dài tối thiểu mỗi đoạn (giây)"),
                new("maxSeconds", "độ dài tối đa mỗi đoạn (giây)"),
                new("duration", "tổng thời lượng video (giây)"),
                new("language", "ngôn ngữ viết tiêu đề và hook")
            ],
            [new("JSON", ShortsFormat), new("clips", ShortsFormat)]),

        [ScriptPromptKind.Review] = new(
            "Bạn là biên kịch review phim chuyên nghiệp hàng triệu view trên YouTube. Hãy tạo {numScenes} câu lời bình tóm tắt phim cực kỳ cuốn hút bằng {language}, " +
            "phong cách: {style}. Mỗi câu tương ứng 1 phân cảnh khoảng {sceneSeconds} giây. Ngắn gọn, hấp dẫn, theo sát diễn biến phim. " +
            ReviewFormat + " " +
            "Tên phim: {movieName}. Chỉ dùng diễn biến có trong nội dung sau, không tự bịa:\n{transcript}",
            [
                new("transcript", "lời thoại phim kèm mốc giây; BẮT BUỘC", "\nChỉ dùng diễn biến có trong nội dung sau, không tự bịa:\n{transcript}"),
                new("numScenes", "số câu/cảnh cần viết"),
                new("language", "ngôn ngữ lời bình"),
                new("style", "phong cách đã chọn ở S04"),
                new("sceneSeconds", "số giây mỗi cảnh"),
                new("movieName", "tên phim")
            ],
            [new("JSON", ReviewFormat), new("scenes", ReviewFormat)]),

        [ScriptPromptKind.Talkshow] = new(
            "Viết phần {part}/{parts} của một kịch bản talkshow hư cấu mới bằng {language}. " +
            "Phần này khoảng {minutes} phút, {words} từ. Tổng chương trình {totalMinutes} phút. Chủ đề: {topic}. Yêu cầu của người dùng: {request}. " +
            "MC hỏi chuyện một khách mời. Diễn biến cụ thể, câu hỏi tự nhiên, chi tiết đời thường, cảm xúc tiết chế. " +
            "{opening}{ending}" +
            "Không dùng tên, danh tính hay lời thoại của MC hoặc kênh có thật. Không khẳng định câu chuyện là có thật. " +
            "Chỉ trả về đối thoại; mỗi đoạn bắt đầu đúng MC: hoặc KHÁCH:. Không tiêu đề, không markdown, không chỉ dẫn sân khấu. MC nói ngắn, khách kể dài hơn. " +
            "Khách kể ở ngôi thứ nhất, tự xưng tôi; MC xưng tôi và gọi khách là bạn. Câu văn tự nhiên khi đọc, ngắt đoạn mỗi 2 đến 4 câu. " +
            "{context}",
            [
                new("topic", "chủ đề đã chọn ở S03; BẮT BUỘC", "\nChủ đề: {topic}."),
                new("request", "ô prompt người dùng nhập ở S03; BẮT BUỘC", "\nYêu cầu của người dùng: {request}."),
                new("context", "các lượt thoại gần nhất để nối mạch (trống ở phần 1); BẮT BUỘC", "\n{context}"),
                new("part", "số thứ tự phần đang viết"),
                new("parts", "tổng số phần (mỗi phần tối đa 3 phút)"),
                new("minutes", "số phút của phần này"),
                new("words", "số từ gợi ý của phần này"),
                new("totalMinutes", "tổng thời lượng chương trình (phút)"),
                new("language", "ngôn ngữ kịch bản"),
                new("opening", "câu dặn mở đầu hoặc tiếp nối tuỳ phần"),
                new("ending", "câu dặn kết thúc hoặc mở đường cho phần sau")
            ],
            [new("KHÁCH:", TalkshowFormat)]),

        [ScriptPromptKind.Whiteboard] = new(
            "Bạn là biên kịch giỏi cho video YouTube/TikTok dạng hoạt hình vẽ tay (whiteboard) giải thích nội dung.\n" +
            WhiteboardFormat + "\n\n" +
            "Quy tắc:\n" +
            "- Đúng {numScenes} cảnh.\n" +
            "- \"narration\": viết bằng {language}, văn nói, giọng \"{tone}\". Mỗi cảnh 2-4 câu (khoảng 30-50 từ). Cảnh 1 mở đầu bằng câu hook thật mạnh. Cảnh cuối kết bằng lời kêu gọi hành động (thích, đăng ký, bình luận). Cảnh áp chót là CLIMAX (bước ngoặt mạnh nhất). Câu cuối của cảnh cuối phải nối liền mạch về câu mở đầu cảnh 1 để video lặp không thấy khớp nối (vẫn giữ lời kêu gọi hành động). Không chỉ dẫn sân khấu, không emoji, không markdown, không đánh số cảnh.\n" +
            "- \"imagePrompt\": viết bằng tiếng Anh. Mô tả MỘT hình ẩn dụ đơn giản, cụ thể cho lời kể của cảnh, có nhân vật hoặc đồ vật dễ nhận ra. Tuyệt đối không có chữ, số, chú thích hay logo trong ảnh. Bố cục cho {orientation}.\n" +
            "- \"title\": tiêu đề video hấp dẫn bằng {language}.\n" +
            "- \"thumbnailText\": tối đa 6 từ bằng {language}, giật tít mạnh cho thumbnail.\n" +
            "- \"seo.title\": tiêu đề chuẩn SEO bằng {language}.\n" +
            "- \"seo.description\": 150-300 từ bằng {language}, nhiều từ khoá, không mốc thời gian.\n" +
            "- \"seo.tags\": 15-25 từ khoá tìm kiếm bằng {language}.\n" +
            "- \"seo.hashtags\": 3-5 hashtag, mỗi cái bắt đầu bằng '#'.",
            [
                new("numScenes", "số cảnh"),
                new("language", "ngôn ngữ lời kể, tiêu đề, SEO"),
                new("tone", "giọng kể đã chọn ở S18"),
                new("orientation", "mô tả khung hình dọc 9:16 hoặc ngang 16:9")
            ],
            // Chủ đề đi ở tin nhắn người dùng riêng nên mẫu này không cần placeholder bắt buộc.
            [new("JSON", WhiteboardFormat), new("imagePrompt", WhiteboardFormat)])
    };

    public static ScriptPromptSpec Spec(ScriptPromptKind kind) => Specs[kind];

    public static string Default(ScriptPromptKind kind) => Specs[kind].Default;

    /// <summary>Mô tả placeholder cho UI, mỗi placeholder một dòng.</summary>
    public static string PlaceholderHelp(ScriptPromptKind kind) =>
        string.Join("\n", Specs[kind].Placeholders.Select(p => $"{{{p.Name}}}: {p.Description}"));

    /// <summary>Những thứ mẫu còn thiếu mà khi chạy sẽ được tự nối thêm (để UI cảnh báo lúc lưu).</summary>
    public static IReadOnlyList<string> Missing(ScriptPromptKind kind, string template)
    {
        var spec = Specs[kind];
        var found = new List<string>();
        found.AddRange(spec.Placeholders.Where(p => p.AppendIfMissing is not null && !Has(template, p.Name)).Select(p => $"{{{p.Name}}}"));
        found.AddRange(spec.Requirements.Where(r => !template.Contains(r.Literal, StringComparison.OrdinalIgnoreCase)).Select(r => $"\"{r.Literal}\""));
        return found;
    }

    /// <summary>Mẫu trống dùng mặc định. Thiếu placeholder/literal bắt buộc thì nối phần tương ứng vào cuối để model không mất dữ liệu đầu vào hay định dạng kết quả.</summary>
    public static string Render(ScriptPromptKind kind, string? custom, IReadOnlyDictionary<string, string> values)
    {
        var spec = Specs[kind];
        var template = string.IsNullOrWhiteSpace(custom) ? spec.Default : custom;
        // Hậu tố định dạng nối trước, dữ liệu (transcript/context) nối sau cùng để nằm cuối prompt.
        foreach (var g in spec.Requirements.GroupBy(r => r.Append))
            if (g.Any(r => !template.Contains(r.Literal, StringComparison.OrdinalIgnoreCase))) template += "\n" + g.Key;
        foreach (var p in spec.Placeholders)
            if (p.AppendIfMissing is not null && !Has(template, p.Name)) template += p.AppendIfMissing;

        // Một lượt thay: giá trị chứa "{...}" (vd. lời thoại) không bị thay lần nữa; token lạ và ngoặc JSON giữ nguyên.
        return Token().Replace(template, m => values.TryGetValue(m.Groups[1].Value, out var v) ? v : m.Value);
    }

    private static bool Has(string template, string name) => template.Contains("{" + name + "}", StringComparison.OrdinalIgnoreCase);
}

/// <summary>Lấy mẫu người dùng đã lưu (nếu có) và đổ giá trị vào placeholder.</summary>
[Service]
public sealed class ScriptPrompts(ISettingsStore settings)
{
    public const string Section = "prompts.script";

    public string Render(ScriptPromptKind kind, IReadOnlyDictionary<string, string> values) =>
        ScriptPromptTemplates.Render(kind, settings.Get<ScriptPromptSettings>(Section).Get(kind), values);
}
