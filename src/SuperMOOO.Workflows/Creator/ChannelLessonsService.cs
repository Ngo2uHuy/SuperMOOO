using SuperMOOO.AI.Llm;
using SuperMOOO.Core.Publishing;
using SuperMOOO.Publishing.Analytics;
using SuperMOOO.Workflows.Review;

namespace SuperMOOO.Workflows.Creator;

/// <param name="Lessons">Bài học Đề xuất vừa lưu (rỗng khi chưa đủ dữ liệu).</param>
/// <param name="Note">Ghi chú thêm (vd. AI lỗi nên dùng bài học tự rút từ số liệu).</param>
public sealed record ChannelLessonAnalysis(ChannelLearningReport Report, IReadOnlyList<ChannelLesson> Lessons, string? Note);

/// <param name="Instruction">Chỉ thị hệ thống đưa vào prompt; trống khi không có bài học đã duyệt.</param>
public sealed record ChannelLessonPrompt(string Instruction, int Count, string Channels)
{
    public static readonly ChannelLessonPrompt Empty = new("", 0, "");
}

/// <summary>
/// "Học từ số liệu kênh": số liệu do <see cref="ChannelLearningService"/> tính, LLM đang chọn ở Cài đặt tóm tắt thành 3–6 bài học có dẫn chứng.
/// Bài học chỉ vào prompt viết kịch bản (S03 Talkshow, S07 review/tóm tắt) sau khi người dùng Duyệt ở S11.
/// </summary>
[Service]
public sealed class ChannelLessonsService(ChannelLearningService learning, LlmProviderRegistry llm)
{
    private const int MinLessons = 3;
    private const int MaxLessons = 6;
    private const int MaxPromptLessons = 12;
    private const int MaxLessonChars = 300;

    public Task<IReadOnlyList<DestinationInfoRow>> ListChannelsAsync(CancellationToken ct = default) => learning.ListChannelsAsync(ct);

    public Task<IReadOnlyList<ChannelLesson>> ListAsync(string? destinationId, CancellationToken ct = default) =>
        learning.ListLessonsAsync(destinationId is null ? null : [destinationId], null, ct);

    public Task<bool> SetStatusAsync(string lessonId, string status, CancellationToken ct = default) => learning.SetStatusAsync(lessonId, status, ct);

    public async Task<ChannelLessonAnalysis> AnalyzeAsync(string destinationId, CancellationToken ct = default)
    {
        var report = await learning.AnalyzeAsync(destinationId, ct);
        if (!report.Enough) return new ChannelLessonAnalysis(report, [], null);

        string? note = null;
        List<(string Text, string Evidence)> items;
        try
        {
            items = await SummarizeAsync(report, ct);
        }
        catch (Exception e) when (e is ProviderException or HttpRequestException or InvalidDataException or JsonException or InvalidOperationException or TaskCanceledException
            && !ct.IsCancellationRequested)
        {
            // Không có AI vẫn cho người dùng bài học thô (mỗi dòng số liệu một bài) để duyệt, thay vì bỏ trắng.
            note = "AI không tóm tắt được (" + e.Message + "); dùng số liệu thô làm bài học.";
            items = [.. report.Findings.Take(MaxLessons).Select(f => (f, f))];
        }

        await learning.SaveProposedAsync(destinationId, items, report.Eligible, ct);
        var saved = await learning.ListLessonsAsync([destinationId], ChannelLessonStatuses.Proposed, ct);
        return new ChannelLessonAnalysis(report, saved, note);
    }

    /// <summary>Chỉ thị từ bài học đã duyệt của các kênh đích; null/rỗng = mọi kênh. Không có bài nào thì trả <see cref="ChannelLessonPrompt.Empty"/>.</summary>
    public async Task<ChannelLessonPrompt> PromptAsync(IReadOnlyCollection<string>? destinationIds, CancellationToken ct = default)
    {
        var ids = destinationIds is { Count: > 0 } ? destinationIds : null;
        var approved = await learning.ListLessonsAsync(ids, ChannelLessonStatuses.Approved, ct);
        if (approved.Count == 0) return ChannelLessonPrompt.Empty;

        var names = (await learning.ListChannelsAsync(ct)).ToDictionary(d => d.DestinationId, d => d.Title);
        var used = approved.OrderByDescending(l => l.UpdatedUtc).Take(MaxPromptLessons).ToList();
        var channels = string.Join(", ", used.Select(l => names.GetValueOrDefault(l.DestinationId, "kênh đã xoá")).Distinct());
        var text = "Bài học rút từ số liệu kênh " + channels + " (người dùng đã duyệt). Áp dụng khi viết kịch bản, tiêu đề và câu mở đầu, " +
                   "nhưng không được trái yêu cầu nội dung và định dạng kết quả ở tin nhắn người dùng:\n" +
                   string.Join("\n", used.Select(l => "- " + l.Text));
        return new ChannelLessonPrompt(text, used.Count, channels);
    }

    private async Task<List<(string Text, string Evidence)>> SummarizeAsync(ChannelLearningReport report, CancellationToken ct)
    {
        var system = "Bạn là chuyên gia phân tích kênh YouTube. Từ số liệu so sánh nhóm video tốt/kém của một kênh, rút ra " +
                     $"{MinLessons} đến {MaxLessons} bài học ngắn bằng tiếng Việt để người viết kịch bản áp dụng cho video sau (tiêu đề, câu mở đầu, độ dài, chủ đề, giờ đăng). " +
                     "Mỗi bài học tối đa 30 từ, là lời khuyên hành động cụ thể. Dẫn chứng chỉ trích đúng con số có trong dữ liệu, không bịa số, " +
                     "không kết luận điều dữ liệu không cho thấy. " +
                     "Trả đúng một JSON object {\"lessons\":[{\"lesson\":\"...\",\"evidence\":\"...\"}]}, không giải thích.";
        var user = $"Kênh: {report.Title} ({report.Platform}). Số video đủ dữ liệu: {report.Eligible}/{report.Total}.\n" +
                   string.Join("\n", report.Findings.Select(f => "- " + f));
        var raw = (await llm.Selected.CompleteAsync(new LlmRequest([new ChatMessage(ChatRole.System, system), new ChatMessage(ChatRole.User, user)],
            MaxTokens: 2048, Temperature: 0.3, JsonOutput: true), ct)).Text;

        var items = new List<(string, string)>();
        if (JsonNode.Parse(StoryboardService.CleanJson(raw))?["lessons"] is JsonArray array)
            foreach (var node in array)
                if ((node?["lesson"] as JsonValue)?.GetValue<string>()?.Trim() is { Length: > 0 } lesson)
                    items.Add((Cut(lesson), Cut((node?["evidence"] as JsonValue)?.GetValue<string>()?.Trim() ?? "")));
        return items.Count > 0 ? [.. items.Take(MaxLessons)] : throw new InvalidDataException("AI không trả bài học hợp lệ.");
    }

    private static string Cut(string s) => s.Length > MaxLessonChars ? s[..MaxLessonChars] : s;
}
