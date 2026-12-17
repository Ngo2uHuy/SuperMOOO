using System.Collections.Concurrent;
using System.Text.RegularExpressions;
using SuperMOOO.Social.Crawlers;

namespace SuperMOOO.Social.Listening;

public enum ViralPeriod { Today, Week, Month, Custom }

/// <summary>From/To (ngày theo giờ máy, tính cả hai đầu) chỉ dùng khi Period = Custom.</summary>
public sealed record ViralQuery(ViralPeriod Period, string Region, IReadOnlyList<string> Platforms, int Limit = 20, bool IncludeMusic = true,
    bool IncludeSearches = true, DateOnly? From = null, DateOnly? To = null);

public sealed record ViralVideo(string Platform, ContentItem Item, double? EngagementRate = null);

public sealed record ViralHashtag(string Platform, string Name, int Rank, long? Posts, long? Views, string? Url);

/// <summary>Chủ đề tính offline: Videos = số video viral có từ khoá/hashtag này, Views = tổng lượt xem các video đó.</summary>
public sealed record ViralTopic(string Keyword, bool IsHashtag, int Videos, long Views);

public sealed record ViralNote(string Platform, string Message, bool IsError = false);

public sealed record ViralReport(ViralQuery Query, DateTimeOffset FetchedAt, IReadOnlyList<ViralVideo> Videos, IReadOnlyList<ViralHashtag> Hashtags,
    IReadOnlyList<MusicChartRow> Music, string? MusicSource, IReadOnlyList<ViralTopic> Topics, IReadOnlyList<ViralNote> Notes,
    IReadOnlyList<TrendingSearch> Searches)
{
    public bool IsEmpty => Videos.Count == 0 && Hashtags.Count == 0 && Music.Count == 0 && Searches.Count == 0;
}

/// <summary>
/// Bảng khả năng nguồn × kỳ của S26: chỉ dùng kỳ mà nguồn thật sự cung cấp (không suy diễn số liệu của kỳ khác).
/// Kỳ không hỗ trợ thì giao diện khoá lựa chọn và hiện lý do.
/// </summary>
public static class ViralCatalog
{
    public static readonly IReadOnlyList<string> Platforms = ["youtube", "tiktok", "douyin", "bilibili"];

    public static string Label(ViralPeriod period) => period switch
    {
        ViralPeriod.Today => "Hôm nay", ViralPeriod.Week => "Tuần", ViralPeriod.Month => "Tháng", _ => "Tuỳ chọn"
    };

    public static string Label(ViralQuery q) => Label(q.Period, q.From, q.To);

    public static string Label(ViralPeriod period, DateOnly? from, DateOnly? to) =>
        period == ViralPeriod.Custom && from is { } f && to is { } t ? $"{f:dd/MM/yyyy}–{t:dd/MM/yyyy}" : Label(period);

    /// <summary>Mốc đăng của kỳ: 24 giờ/7/30 ngày lùi từ bây giờ (không có mốc cuối), hoặc khoảng ngày tuỳ chọn.</summary>
    public static (DateTimeOffset After, DateTimeOffset? Before) Window(ViralPeriod period, DateOnly? from, DateOnly? to) =>
        period == ViralPeriod.Custom ? Range(from, to) : (DateTimeOffset.UtcNow - Span(period), null);

    // Nguồn chỉ có bảng theo kỳ cố định: không lọc lại theo ngày đăng vì dễ bị hiểu nhầm là xếp hạng của khoảng ngày.
    private const string FixedOnly = "Nguồn chỉ có bảng theo kỳ cố định, không cho chọn khoảng ngày tuỳ ý; chọn Hôm nay/Tuần/Tháng.";

    /// <summary>Khoảng UTC [đầu ngày From, đầu ngày sau To) theo giờ máy; lỗi khi thiếu ngày, From &gt; To hoặc To sau hôm nay.</summary>
    public static (DateTimeOffset After, DateTimeOffset Before) Range(DateOnly? from, DateOnly? to)
    {
        if (from is not { } f || to is not { } t) throw new ArgumentException("Chọn đủ Từ ngày và Đến ngày.");
        if (f > t) throw new ArgumentException("Từ ngày phải trước hoặc bằng Đến ngày.");
        if (t > DateOnly.FromDateTime(DateTime.Now)) throw new ArgumentException("Đến ngày không được sau hôm nay.");
        return (new DateTimeOffset(f.ToDateTime(TimeOnly.MinValue, DateTimeKind.Local)), new DateTimeOffset(t.AddDays(1).ToDateTime(TimeOnly.MinValue, DateTimeKind.Local)));
    }

    /// <summary>Mốc bắt đầu kỳ tính lùi từ lúc lấy: 24 giờ, 7 ngày, 30 ngày.</summary>
    public static TimeSpan Span(ViralPeriod period) => period switch
    {
        ViralPeriod.Today => TimeSpan.FromDays(1), ViralPeriod.Week => TimeSpan.FromDays(7), _ => TimeSpan.FromDays(30)
    };

    public static TrendSupport Videos(string platform, ViralPeriod period) => (platform, period) switch
    {
        ("youtube", _) => new(true, "YouTube Data API: search.list (order=viewCount, đăng trong 24 giờ/7/30 ngày qua hoặc khoảng ngày tuỳ chọn) + videos.list lấy số liệu. Mỗi lần lấy tốn ~101 đơn vị hạn mức (search 100); "
                                    + "khu vực chỉ lọc video xem được ở đó. Cần API key ở Cài đặt > Nền tảng."),
        (_, ViralPeriod.Custom) => new(false, FixedOnly),
        ("tiktok", ViralPeriod.Week) => new(true, "TikTok Creative Center: video nổi bật đăng 7 ngày qua (có ở US/JP/VN/TH/ID; khách chỉ xem được 4 video, lưu cookie TikTok để lấy thêm)."),
        ("tiktok", ViralPeriod.Today) => new(false, "TikTok Creative Center không có bảng video theo ngày; chọn \"Tuần\"."),
        ("tiktok", _) => new(false, "Chưa hỗ trợ bảng video 30 ngày của TikTok Creative Center (chưa xác minh được tham số kỳ); chọn \"Tuần\"."),
        ("bilibili", ViralPeriod.Today) => new(true, "Bảng xếp hạng Bilibili (nguồn cập nhật hằng ngày, xếp theo điểm của nguồn); chỉ dữ liệu Trung Quốc, không lọc khu vực."),
        ("bilibili", _) => new(false, "Bilibili chỉ có bảng xếp hạng cập nhật hằng ngày; chọn \"Hôm nay\"."),
        ("douyin", _) => new(false, "Douyin chỉ có bảng nổi bật công khai (chủ đề, không có danh sách video)."),
        _ => new(false, "Nền tảng này chưa có nguồn video viral.")
    };

    public static TrendSupport Hashtags(string platform, ViralPeriod period) => (platform, period) switch
    {
        ("youtube", _) => new(true, "Đếm hashtag/tags trong các video viral của kỳ (cùng lượt lấy video, không tốn thêm hạn mức); \"Số bài\" = số video có hashtag."),
        (_, ViralPeriod.Custom) => new(false, FixedOnly),
        ("tiktok", ViralPeriod.Week or ViralPeriod.Month) => new(true, "TikTok Creative Center: hashtag nổi bật 7/30 ngày (khách chỉ xem được 3 hashtag; lưu cookie TikTok để lấy thêm)."),
        ("tiktok", _) => new(false, "TikTok Creative Center không có bảng hashtag theo ngày; chọn \"Tuần\" hoặc \"Tháng\"."),
        ("douyin", ViralPeriod.Today) => new(true, "Bảng nổi bật (热榜) Douyin theo thời gian thực; cột Lượt xem là chỉ số độ hot của nguồn. Chỉ dữ liệu Trung Quốc."),
        ("douyin", _) => new(false, "Douyin chỉ có bảng nổi bật hiện tại; chọn \"Hôm nay\"."),
        ("bilibili", ViralPeriod.Today) => new(true, "Từ khoá tìm kiếm hot (热搜) Bilibili theo thời gian thực; cột Lượt xem là điểm độ hot. Chỉ dữ liệu Trung Quốc."),
        ("bilibili", _) => new(false, "Bilibili chỉ có từ khoá hot hiện tại; chọn \"Hôm nay\"."),
        _ => new(false, "Nền tảng này chưa có nguồn hashtag viral.")
    };

    public static bool Supports(string platform, ViralPeriod period) => Videos(platform, period).Supported || Hashtags(platform, period).Supported;

    public static string Hint(string platform, ViralPeriod period) => $"Video: {Videos(platform, period).Hint}\nHashtag: {Hashtags(platform, period).Hint}";

    public static TrendSupport Searches(ViralPeriod period) => period == ViralPeriod.Custom
        ? new(false, "Google Trends (RSS) chỉ có tìm kiếm thịnh hành 24 giờ qua, không chọn được khoảng ngày.")
        : period == ViralPeriod.Today
        ? new(true, "Google Trends (RSS tìm kiếm thịnh hành): tìm kiếm Google nói chung (không riêng YouTube) 24 giờ qua theo khu vực; lượng tìm kiếm là mức ước lượng nguồn công bố (vd 200+).")
        : new(false, "Google Trends chỉ công bố tìm kiếm thịnh hành 24 giờ qua qua RSS; chưa có nguồn công khai ổn định cho top tìm kiếm tuần/tháng. Tab \"Phân tích từ khoá\" cần từ khoá gốc.");

    public static TrendSupport Music(ViralPeriod period) => period == ViralPeriod.Custom
        ? new(false, "Apple Music Most Played chỉ có bảng hiện tại, không chọn được khoảng ngày.")
        : new(true, MusicHint);

    public const string MusicHint = "Apple Music Most Played: bảng hiện tại do nguồn quy định (không theo Hôm nay/Tuần/Tháng), chỉ thứ hạng, không có lượt nghe. "
                                    + "Nhạc viral TikTok (Creative Center) chưa tích hợp.";
}

/// <summary>
/// Tổng hợp báo cáo viral (S26 + báo cáo Telegram): top video, hashtag, nhạc và chủ đề đếm offline từ tiêu đề/hashtag video viral.
/// Kết quả từng nguồn giữ 30 phút để lịch Telegram và màn hình không gọi lại (YouTube search tốn 100 đơn vị/lần). Nguồn lỗi ghi vào Notes, không làm hỏng cả báo cáo.
/// </summary>
[Service]
public sealed partial class ViralReportService(YouTubeDataApiClient youtube, TikTokCreativeCenter creativeCenter, TrendService trends, MusicChartsService music,
    KeywordAnalysisService keywords, AuditLogService audit)
{
    // Mẫu video để đếm chủ đề lớn hơn số dòng hiển thị; YouTube search 1 trang tối đa 50.
    private const int Sample = 50;

    private readonly ConcurrentDictionary<string, (DateTimeOffset At, object Value)> _cache = new();

    [GeneratedRegex(@"#([\p{L}\p{M}\p{N}_]+)")] private static partial Regex HashtagPattern();
    [GeneratedRegex(@"[\p{L}\p{M}\p{N}]+")] private static partial Regex WordPattern();

    // Từ chức năng vi/en và từ chung của nền tảng (shorts, fyp…) xuất hiện ở mọi video nên không phải chủ đề.
    private static readonly HashSet<string> StopWords = new(StringComparer.OrdinalIgnoreCase)
    {
        "the", "and", "for", "with", "you", "your", "this", "that", "are", "was", "but", "not", "all", "from", "have", "has", "had", "what", "when", "how",
        "who", "why", "out", "our", "can", "will", "just", "get", "got", "new", "one", "his", "her", "she", "him", "they", "them", "its", "into", "about", "more",
        "most", "than", "then", "there", "here", "over", "after", "before", "day", "vs", "feat", "ft", "official", "video", "music", "full", "part", "ep", "episode",
        "mv", "lyrics", "lyric", "audio", "live", "shorts", "short", "fyp", "foryou", "foryoupage", "viral", "trending", "tiktok", "youtube", "xuhuong", "xh",
        "của", "và", "các", "những", "một", "cho", "với", "không", "này", "khi", "thì", "là", "có", "được", "người", "trong", "đã", "sẽ", "đang", "rất", "cũng",
        "như", "để", "mà", "nhưng", "nào", "gì", "lại", "ra", "vào", "lên", "xuống", "đi", "đến", "từ", "về", "bị", "bởi", "nên", "vì", "hay", "hoặc", "thế",
        "nhất", "nhiều", "ai", "anh", "em", "chị", "tôi", "bạn", "mình", "ơi", "nha", "nhé", "luôn", "phần", "tập", "full", "hd", "4k"
    };

    public async Task<ViralReport> BuildAsync(ViralQuery query, bool refresh = false, CancellationToken ct = default)
    {
        var q = query with { Region = query.Region.ToUpperInvariant(), Limit = Math.Clamp(query.Limit, 1, 50) };
        if (q.Period == ViralPeriod.Custom) ViralCatalog.Range(q.From, q.To);
        else q = q with { From = null, To = null };
        var videos = new List<ViralVideo>();
        var hashtags = new List<ViralHashtag>();
        var notes = new List<ViralNote>();
        var sample = new List<(ContentItem Video, IReadOnlyList<string> Tags)>();

        foreach (var platform in q.Platforms.Distinct())
        {
            if (!ViralCatalog.Supports(platform, q.Period))
            {
                notes.Add(new(platform, ViralCatalog.Videos(platform, q.Period).Hint));
                continue;
            }

            try
            {
                var (v, h, s, note) = await FetchAsync(platform, q, refresh, ct);
                videos.AddRange(v);
                hashtags.AddRange(h);
                sample.AddRange(s);
                if (note is not null) notes.Add(new(platform, note));
            }
            catch (Exception ex) when (ex is ProviderException or ArgumentException or NotSupportedException or InvalidOperationException or IOException)
            {
                notes.Add(new(platform, ex.Message, true));
            }
        }

        IReadOnlyList<MusicChartRow> songs = [];
        string? musicSource = null;
        if (q.IncludeMusic && !ViralCatalog.Music(q.Period).Supported) notes.Add(new("apple", ViralCatalog.Music(q.Period).Hint));
        else if (q.IncludeMusic)
        {
            try
            {
                var chart = await music.GetAsync(new MusicChartFilter("apple", q.Region, "current"), refresh, ct);
                songs = [.. chart.Rows.Take(q.Limit)];
                musicSource = chart.SourceTitle + (chart.ChartDate is { } d ? $" ({d:dd/MM/yyyy})" : "");
            }
            catch (Exception ex) when (ex is ProviderException or ArgumentException or NotSupportedException or FormatException or IOException
                                           or System.Text.Json.JsonException)
            {
                notes.Add(new("apple", $"Apple Music: {ex.Message}", true));
            }
        }

        IReadOnlyList<TrendingSearch> searches = [];
        if (q.IncludeSearches)
        {
            var support = ViralCatalog.Searches(q.Period);
            if (!support.Supported) notes.Add(new("google", support.Hint));
            else
            {
                try
                {
                    searches = [.. (await AuditedAsync("google", "trending_searches", q.Region, () => keywords.TrendingSearchesAsync(q.Region, refresh, ct))).Take(q.Limit)];
                }
                catch (Exception ex) when (ex is ProviderException or ArgumentException)
                {
                    notes.Add(new("google", $"Google Trends: {ex.Message}", true));
                }
            }
        }

        return new ViralReport(q, DateTimeOffset.UtcNow,
            [.. videos.OrderByDescending(v => v.Item.ViewCount ?? 0)],
            hashtags,
            songs, musicSource, CountTopics(sample, q.Limit), notes, searches);
    }

    private async Task<(List<ViralVideo>, List<ViralHashtag>, List<(ContentItem, IReadOnlyList<string>)>, string?)> FetchAsync(string platform, ViralQuery q,
        bool refresh, CancellationToken ct)
    {
        var videos = new List<ViralVideo>();
        var hashtags = new List<ViralHashtag>();
        var sample = new List<(ContentItem, IReadOnlyList<string>)>();
        string? note = null;
        switch (platform)
        {
            case "youtube":
            {
                var (after, before) = ViralCatalog.Window(q.Period, q.From, q.To);
                var found = await CachedAsync($"youtube|{q.Period}|{q.From}|{q.To}|{q.Region}", refresh, () => AuditedAsync("youtube", "viral_videos",
                    $"{q.Region} {ViralCatalog.Label(q)}", () => youtube.SearchTopViewedAsync(q.Region, after, Sample, ct, before)));
                videos.AddRange(found.Take(q.Limit).Select(f => new ViralVideo("youtube", f.Video)));
                sample.AddRange(found);
                hashtags.AddRange(CountHashtags(found).Take(q.Limit).Select((t, i) => new ViralHashtag("youtube", t.Name, i + 1, t.Posts, t.Views,
                    $"https://www.youtube.com/hashtag/{Uri.EscapeDataString(t.Name.Replace(" ", ""))}")));
                break;
            }
            case "tiktok":
            {
                if (q.Period == ViralPeriod.Week)
                {
                    if (TikTokCreativeCenter.VideoCountries.Contains(q.Region))
                    {
                        var found = await CachedAsync($"tiktok|videos|{q.Region}", refresh, () => AuditedAsync("tiktok", "viral_videos", $"{q.Region} 7d",
                            () => creativeCenter.TopVideosAsync(q.Region, null, Sample, ct)));
                        videos.AddRange(found.Take(q.Limit).Select(f => new ViralVideo("tiktok", f.Video, f.EngagementRate)));
                        sample.AddRange(found.Select(f => (f.Video, (IReadOnlyList<string>)[])));
                    }
                    else note = $"Bảng video TikTok Creative Center chỉ có ở {string.Join(", ", TikTokCreativeCenter.VideoCountries)}.";
                }

                if (TikTokCreativeCenter.HashtagCountries.Contains(q.Region))
                {
                    var days = q.Period == ViralPeriod.Month ? 30 : 7;
                    var tags = await CachedAsync($"tiktok|hashtags|{q.Region}|{days}", refresh, () => AuditedAsync("tiktok", "viral_hashtags", $"{q.Region} {days}d",
                        () => creativeCenter.HashtagsAsync(q.Region, null, Sample, ct, days)));
                    hashtags.AddRange(tags.Take(q.Limit).Select(h => new ViralHashtag("tiktok", h.Name, h.Rank, h.Posts, h.Views,
                        $"https://www.tiktok.com/tag/{Uri.EscapeDataString(h.Name)}")));
                }
                else note = JoinNote(note, "Khu vực này không có bảng hashtag TikTok Creative Center.");

                if (videos.Count + hashtags.Count < 5)
                    note = JoinNote(note, "Creative Center cho khách xem rất ít mục; lưu cookie TikTok ở Cài đặt > Nền tảng để lấy thêm.");
                break;
            }
            case "douyin":
            {
                var result = await trends.GetAsync(new TrendQuery("douyin", TrendMode.Hashtags, Limit: q.Limit), refresh, ct);
                hashtags.AddRange(result.Hashtags.Select(h => new ViralHashtag("douyin", h.Name, h.Rank, h.Posts, h.Views, h.Url)));
                break;
            }
            case "bilibili":
            {
                var ranking = await trends.GetAsync(new TrendQuery("bilibili", TrendMode.Videos, Limit: Sample), refresh, ct);
                videos.AddRange(ranking.Videos.Take(q.Limit).Select(v => new ViralVideo("bilibili", v.Item)));
                sample.AddRange(ranking.Videos.Select(v => (v.Item, (IReadOnlyList<string>)[])));
                var words = await trends.GetAsync(new TrendQuery("bilibili", TrendMode.Hashtags, Limit: q.Limit), refresh, ct);
                hashtags.AddRange(words.Hashtags.Select(h => new ViralHashtag("bilibili", h.Name, h.Rank, h.Posts, h.Views, h.Url)));
                break;
            }
        }

        return (videos, hashtags, sample, note);
    }

    private static string JoinNote(string? a, string b) => a is null ? b : $"{a} {b}";

    private async Task<T> CachedAsync<T>(string key, bool refresh, Func<Task<T>> fetch) where T : class
    {
        if (!refresh && _cache.TryGetValue(key, out var hit) && DateTimeOffset.UtcNow - hit.At < TrendService.CacheTtl && hit.Value is T value) return value;
        var fresh = await fetch();
        _cache[key] = (DateTimeOffset.UtcNow, fresh);
        return fresh;
    }

    private async Task<T> AuditedAsync<T>(string platform, string action, string target, Func<Task<T>> fetch) where T : System.Collections.IEnumerable
    {
        try
        {
            var result = await fetch();
            await audit.AddAsync(platform, action, target, "success", result.Cast<object>().Count(), CancellationToken.None);
            return result;
        }
        catch (ProviderException)
        {
            await audit.AddAsync(platform, action, target, "failed", 0, CancellationToken.None);
            throw;
        }
    }

    private static IEnumerable<(string Name, int Posts, long Views)> CountHashtags(IEnumerable<(ContentItem Video, IReadOnlyList<string> Tags)> sample)
    {
        var stats = new Dictionary<string, (string Name, int Posts, long Views)>(StringComparer.OrdinalIgnoreCase);
        foreach (var (video, tags) in sample)
        {
            var found = HashtagPattern().Matches($"{video.Title} {video.Content}").Select(m => m.Groups[1].Value).Concat(tags)
                .Select(t => t.Trim().TrimStart('#')).Where(t => t.Length > 1).Distinct(StringComparer.OrdinalIgnoreCase);
            foreach (var tag in found)
            {
                var s = stats.GetValueOrDefault(tag, (tag, 0, 0));
                stats[tag] = (s.Name, s.Posts + 1, s.Views + (video.ViewCount ?? 0));
            }
        }

        return stats.Values.Where(s => s.Posts > 1).OrderByDescending(s => s.Posts).ThenByDescending(s => s.Views);
    }

    /// <summary>
    /// Đếm từ khoá trong tiêu đề và hashtag (#… trong tiêu đề/mô tả + tags) của mẫu video viral: gộp hoa/thường và dấu #, bỏ stopword vi/en,
    /// mỗi video tính một lần cho mỗi từ. Chỉ giữ từ xuất hiện ở ≥ 2 video; xếp theo số video rồi tổng lượt xem.
    /// </summary>
    public static IReadOnlyList<ViralTopic> CountTopics(IEnumerable<(ContentItem Video, IReadOnlyList<string> Tags)> sample, int limit)
    {
        var stats = new Dictionary<string, (string Name, bool Hashtag, int Videos, long Views)>(StringComparer.OrdinalIgnoreCase);
        foreach (var (video, tags) in sample)
        {
            var tagged = HashtagPattern().Matches($"{video.Title} {video.Content}").Select(m => m.Groups[1].Value).Concat(tags)
                .Select(t => t.Trim().TrimStart('#').ToLowerInvariant()).Where(Keep).ToHashSet();
            var words = WordPattern().Matches(video.Title ?? "").Select(m => m.Value.ToLowerInvariant()).Where(Keep).ToHashSet();
            foreach (var word in words.Union(tagged))
            {
                var s = stats.GetValueOrDefault(word, (word, false, 0, 0));
                stats[word] = (s.Name, s.Hashtag || tagged.Contains(word), s.Videos + 1, s.Views + (video.ViewCount ?? 0));
            }
        }

        return [.. stats.Values.Where(s => s.Videos > 1).OrderByDescending(s => s.Videos).ThenByDescending(s => s.Views).Take(limit)
            .Select(s => new ViralTopic(s.Name, s.Hashtag, s.Videos, s.Views))];
    }

    // Từ 1–2 ký tự Latin (a, ok, 2…) hay số thuần không mang chủ đề; chữ CJK 2 ký tự vẫn có nghĩa nên giữ.
    private static bool Keep(string word) =>
        word.Length is > 1 and <= 40 && !word.All(char.IsDigit) && !StopWords.Contains(word) && (word.Length > 2 || word.Any(c => c > '⺀'));
}
