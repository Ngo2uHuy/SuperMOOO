using System.Globalization;
using System.Text.RegularExpressions;

namespace SuperMOOO.Publishing.Analytics;

/// <param name="Enough">false = chưa đủ video đủ dữ liệu, không kết luận (<see cref="Needed"/> = số video cần thêm).</param>
/// <param name="Eligible">Số video dùng được (đủ lượt xem, đủ tuổi, có số đo chính).</param>
/// <param name="Findings">Số liệu so sánh nhóm tốt/kém, mỗi dòng một ý (đưa cho LLM và hiện làm dẫn chứng).</param>
public sealed record ChannelLearningReport(
    string DestinationId, string Title, string Platform, bool Enough, int Eligible, int Total, int Needed, string MetricName,
    IReadOnlyList<string> Findings, string Message);

/// <summary>
/// Học từ số liệu kênh: so nhóm video tốt/kém (theo % xem trung bình, thiếu thì thời lượng xem trung bình, cuối cùng là lượt xem)
/// rồi rút số liệu về độ dài tiêu đề, kiểu mở đầu, độ dài video, chủ đề (thẻ), tương tác và giờ đăng (<see cref="BestTimeService"/>).
/// Chỉ thống kê, không gọi LLM; bài học do tầng Workflows tóm tắt rồi lưu ở trạng thái Đề xuất.
/// Lượt hiển thị/CTR thumbnail không có trong YouTube Analytics API nên ngưỡng tin cậy dùng lượt xem.
/// </summary>
[Service]
public sealed partial class ChannelLearningService(
    IAnalyticsRepository analytics, IChannelLessonRepository lessons, BestTimeService bestTimes, IClock clock, AnalyticsOptions options)
{
    public const int MinViews = 100;
    public const int MinVideos = 6;
    private const int MinGroup = 2;
    private const int MinTagVideos = 2;

    public static readonly IReadOnlyList<string> OpeningKinds = ["Câu hỏi", "Số liệu", "Kể chuyện", "Khẳng định/khác"];

    [GeneratedRegex(@"\d")]
    private static partial Regex Digit();

    [GeneratedRegex(@"(?i)\b(tại sao|vì sao|làm sao|làm thế nào|thế nào|có nên|bao nhiêu|là gì|ai là|why|how|what|which|should)\b")]
    private static partial Regex QuestionWords();

    [GeneratedRegex(@"(?i)\b(tôi|mình|câu chuyện|chuyện|hành trình|kể|ngày|khi|lần đầu|story|my|i)\b")]
    private static partial Regex StoryWords();

    public async Task<IReadOnlyList<DestinationInfoRow>> ListChannelsAsync(CancellationToken ct) =>
        [.. (await analytics.ListDestinationsAsync(ct)).Where(d => !d.Removed)];

    public Task<IReadOnlyList<ChannelLesson>> ListLessonsAsync(IReadOnlyCollection<string>? destinationIds, string? status, CancellationToken ct) =>
        lessons.ListAsync(destinationIds, status, ct);

    public Task<bool> SetStatusAsync(string lessonId, string status, CancellationToken ct) =>
        status is ChannelLessonStatuses.Approved or ChannelLessonStatuses.Rejected or ChannelLessonStatuses.Proposed
            ? lessons.SetStatusAsync(lessonId, status, clock.UtcNow, ct)
            : throw new ArgumentException("Trạng thái bài học không hợp lệ.");

    public Task SaveProposedAsync(string destinationId, IReadOnlyList<(string Text, string Evidence)> items, int sampleCount, CancellationToken ct)
    {
        var now = clock.UtcNow;
        return lessons.ReplaceProposedAsync(destinationId, [.. items.Select(i => new ChannelLesson(Guid.NewGuid().ToString("N"), destinationId,
            i.Text, i.Evidence, ChannelLessonStatuses.Proposed, sampleCount, now, now))], ct);
    }

    /// <summary>Kiểu mở đầu theo tiêu đề (heuristic, không gọi AI): câu hỏi → số liệu → kể chuyện → còn lại.</summary>
    public static string OpeningKind(string title)
    {
        if (title.Contains('?') || QuestionWords().IsMatch(title)) return OpeningKinds[0];
        if (Digit().IsMatch(title)) return OpeningKinds[1];
        return StoryWords().IsMatch(title) ? OpeningKinds[2] : OpeningKinds[3];
    }

    private sealed record Sample(LearningPost Post, double Score, double Views, double? Likes, double? Comments, double? SubscribersGained);

    public async Task<ChannelLearningReport> AnalyzeAsync(string destinationId, CancellationToken ct)
    {
        var channel = (await analytics.ListDestinationsAsync(ct)).FirstOrDefault(d => d.DestinationId == destinationId && !d.Removed)
            ?? throw new KeyNotFoundException("Không tìm thấy kênh.");
        var now = clock.UtcNow;
        var posts = await lessons.ListPostsAsync(destinationId, now - options.MatureAge, ct);
        var latest = new Dictionary<(string, string), double>();
        if (posts.Count > 0)
            foreach (var p in (await analytics.ListPointsAsync([destinationId], [.. posts.Select(p => p.PublicationId)], posts.Min(p => p.PublishedUtc), now, ct))
                .Where(p => p.PublicationId is not null && p.Status == MetricStatus.Ok && p.Value is not null)
                .GroupBy(p => (p.PublicationId!, p.MetricKey)))
                latest[p.Key] = p.MaxBy(x => x.CapturedUtc)!.Value!.Value;
        double? Get(string id, string key) => latest.TryGetValue((id, key), out var v) ? v : null;

        var viewKey = MetricKeys.PrimaryView(channel.Platform);
        var viewed = posts.Where(p => Get(p.PublicationId, viewKey) is >= MinViews).ToList();
        // Ưu tiên số đo giữ chân người xem; kênh chưa bật YouTube Analytics thì đành dùng lượt xem (lệch theo tuổi bài).
        (string Key, string Name, Func<double, string> Format)[] measures =
        [
            (MetricKeys.AvgViewPercentage, "tỷ lệ xem trung bình", v => $"{N(v)}%"),
            (MetricKeys.AvgViewDurationSec, "thời lượng xem trung bình", Clock),
            (viewKey, "lượt xem", v => N(v, "#,0"))
        ];
        var measure = measures.FirstOrDefault(m => viewed.Count(p => Get(p.PublicationId, m.Key) is not null) >= MinVideos);
        if (measure.Key is null) measure = measures.MaxBy(m => viewed.Count(p => Get(p.PublicationId, m.Key) is not null));

        var samples = viewed.Where(p => Get(p.PublicationId, measure.Key) is not null)
            .Select(p => new Sample(p, Get(p.PublicationId, measure.Key)!.Value, Get(p.PublicationId, viewKey)!.Value,
                Get(p.PublicationId, MetricKeys.Likes) ?? Get(p.PublicationId, MetricKeys.Reactions), Get(p.PublicationId, MetricKeys.Comments),
                Get(p.PublicationId, MetricKeys.SubscribersGained)))
            .OrderByDescending(s => s.Score).ToList();

        if (samples.Count < MinVideos)
        {
            var need = MinVideos - samples.Count;
            return new ChannelLearningReport(channel.DestinationId, channel.Title, channel.Platform.ToString(), false, samples.Count, posts.Count, need,
                measure.Name, [],
                $"Chưa đủ dữ liệu để kết luận: cần ít nhất {MinVideos} video có từ {MinViews} lượt xem, đăng trước {options.MatureAge.TotalDays:0} ngày " +
                $"và đã đồng bộ số {measure.Name}; hiện có {samples.Count}/{posts.Count} video dùng được. Cần thêm {need} video.");
        }

        var findings = Compare(samples, measure.Name, measure.Format);
        var best = (await bestTimes.GetAsync(new GetBestTimesRequest(DestinationId: destinationId), ct)).Channels.FirstOrDefault();
        if (best is { Status: BestTimeStatuses.Ok, Buckets.Count: > 0 })
            findings.Add("Giờ đăng tốt (giờ Việt Nam, lượt xem trên 1000 follower): " +
                string.Join("; ", best.Buckets.Select(b => $"{Day(b.Day)} {b.Hour}h (điểm {N(b.Score)}, {b.Samples} bài)")) + ".");
        if (measure.Key == viewKey)
            findings.Add("Lưu ý: chưa có số giữ chân người xem (bật YouTube Analytics trong Cài đặt rồi kết nối lại), nhóm tốt/kém đang xếp theo lượt xem nên lệch theo tuổi video.");

        return new ChannelLearningReport(channel.DestinationId, channel.Title, channel.Platform.ToString(), true, samples.Count, posts.Count, 0,
            measure.Name, findings, $"Đã so {samples.Count}/{posts.Count} video theo {measure.Name}.");
    }

    private static List<string> Compare(List<Sample> samples, string metric, Func<double, string> fmt)
    {
        var k = Math.Max(MinGroup, samples.Count / 3);
        var good = samples.Take(k).ToList();
        var bad = samples.TakeLast(k).ToList();
        var lines = new List<string>
        {
            $"Xếp {samples.Count} video theo {metric}: nhóm tốt ({good.Count} video) trung vị {fmt(Median(good.Select(s => s.Score)))}, " +
            $"nhóm kém ({bad.Count} video) {fmt(Median(bad.Select(s => s.Score)))}, cả kênh {fmt(Median(samples.Select(s => s.Score)))}.",
            $"Ví dụ nhóm tốt: {string.Join(" | ", good.Take(3).Select(s => $"\"{s.Post.Title}\" ({fmt(s.Score)})"))}.",
            $"Ví dụ nhóm kém: {string.Join(" | ", bad.TakeLast(3).Select(s => $"\"{s.Post.Title}\" ({fmt(s.Score)})"))}.",
            $"Độ dài tiêu đề (ký tự, trung vị): nhóm tốt {N(Median(good.Select(s => (double)s.Post.Title.Length)))}, " +
            $"nhóm kém {N(Median(bad.Select(s => (double)s.Post.Title.Length)))}."
        };

        var kinds = samples.GroupBy(s => OpeningKind(s.Post.Title)).Where(g => g.Count() >= MinGroup)
            .OrderByDescending(g => Median(g.Select(s => s.Score))).ToList();
        if (kinds.Count > 0)
            lines.Add("Kiểu mở đầu tiêu đề (trung vị " + metric + "): " + string.Join("; ", kinds.Select(g =>
                $"{g.Key} {fmt(Median(g.Select(s => s.Score)))} ({g.Count()} video, {good.Count(s => OpeningKind(s.Post.Title) == g.Key)} ở nhóm tốt, " +
                $"{bad.Count(s => OpeningKind(s.Post.Title) == g.Key)} ở nhóm kém)")) + ".");

        var goodDur = good.Where(s => s.Post.DurationSec is not null).Select(s => s.Post.DurationSec!.Value).ToList();
        var badDur = bad.Where(s => s.Post.DurationSec is not null).Select(s => s.Post.DurationSec!.Value).ToList();
        if (goodDur.Count >= MinGroup && badDur.Count >= MinGroup)
            lines.Add($"Độ dài video (trung vị): nhóm tốt {Clock(Median(goodDur))}, nhóm kém {Clock(Median(badDur))}.");

        var overall = Median(samples.Select(s => s.Score));
        var tags = samples.SelectMany(s => s.Post.Tags.Select(t => t.Trim().ToLowerInvariant()).Where(t => t.Length > 0).Distinct().Select(t => (Tag: t, s.Score)))
            .GroupBy(x => x.Tag).Where(g => g.Count() >= MinTagVideos)
            .Select(g => (g.Key, Count: g.Count(), Median: Median(g.Select(x => x.Score)))).ToList();
        if (tags.Count > 0)
        {
            var top = tags.Where(t => t.Median > overall).OrderByDescending(t => t.Median).Take(3).ToList();
            var low = tags.Where(t => t.Median < overall).OrderBy(t => t.Median).Take(3).ToList();
            if (top.Count > 0) lines.Add("Chủ đề (thẻ) trên trung vị kênh: " + string.Join("; ", top.Select(t => $"{t.Key} {fmt(t.Median)} ({t.Count} video)")) + ".");
            if (low.Count > 0) lines.Add("Chủ đề (thẻ) dưới trung vị kênh: " + string.Join("; ", low.Select(t => $"{t.Key} {fmt(t.Median)} ({t.Count} video)")) + ".");
        }

        static double? Engagement(Sample s) => s.Likes is null && s.Comments is null ? null : ((s.Likes ?? 0) + (s.Comments ?? 0)) * 100 / s.Views;
        var goodEng = good.Select(Engagement).OfType<double>().ToList();
        var badEng = bad.Select(Engagement).OfType<double>().ToList();
        if (goodEng.Count >= MinGroup && badEng.Count >= MinGroup)
            lines.Add($"Tương tác (thích + bình luận trên lượt xem, trung vị): nhóm tốt {N(Median(goodEng), "0.##")}%, nhóm kém {N(Median(badEng), "0.##")}%.");

        var goodSubs = good.Where(s => s.SubscribersGained is not null).Select(s => s.SubscribersGained!.Value * 1000 / s.Views).ToList();
        var badSubs = bad.Where(s => s.SubscribersGained is not null).Select(s => s.SubscribersGained!.Value * 1000 / s.Views).ToList();
        if (goodSubs.Count >= MinGroup && badSubs.Count >= MinGroup)
            lines.Add($"Người đăng ký mới trên 1000 lượt xem (trung vị): nhóm tốt {N(Median(goodSubs), "0.#")}, nhóm kém {N(Median(badSubs), "0.#")}.");
        return lines;
    }

    private static double Median(IEnumerable<double> values)
    {
        var sorted = values.Order().ToList();
        if (sorted.Count == 0) return 0;
        var mid = sorted.Count / 2;
        return sorted.Count % 2 == 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
    }

    private static string N(double v, string format = "0.#") => v.ToString(format, CultureInfo.GetCultureInfo("vi-VN"));

    private static string Clock(double seconds) => TimeSpan.FromSeconds(Math.Round(seconds)) is var t && t.TotalHours >= 1
        ? t.ToString(@"h\:mm\:ss", CultureInfo.InvariantCulture)
        : t.ToString(@"m\:ss", CultureInfo.InvariantCulture);

    private static string Day(string day) => Enum.TryParse<DayOfWeek>(day, out var d)
        ? d switch
        {
            DayOfWeek.Sunday => "Chủ nhật",
            DayOfWeek.Monday => "Thứ 2",
            DayOfWeek.Tuesday => "Thứ 3",
            DayOfWeek.Wednesday => "Thứ 4",
            DayOfWeek.Thursday => "Thứ 5",
            DayOfWeek.Friday => "Thứ 6",
            _ => "Thứ 7"
        }
        : day;
}
