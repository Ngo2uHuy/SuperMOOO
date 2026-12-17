using System.Collections.Concurrent;
using System.Globalization;
using SuperMOOO.Social.Crawlers;
using SuperMOOO.Social.Platforms;

namespace SuperMOOO.Social.Listening;

public sealed record KeywordFilter(string Platform, string Keyword, string Region, string Period, int Category);
public sealed record KeywordQueryRow(string Query, int? Interest, double? Growth, bool Breakout);
public sealed record KeywordAnalysisResult(KeywordFilter Filter, IReadOnlyList<KeywordQueryRow> Top,
    IReadOnlyList<KeywordQueryRow> Rising, DateTimeOffset FetchedAt, bool FromCache = false);
public sealed record KeywordFilterOption(string Value, string Label);

/// <summary>Một mục "tìm kiếm thịnh hành" của Google Trends; Traffic là mức ước lượng nguồn công bố (vd "200+"), không quy đổi thành số.</summary>
public sealed record TrendingSearch(string Query, string? Traffic, DateTimeOffset? StartedAt, string Url, string? NewsTitle, string? NewsUrl);

public static class KeywordAnalysisCatalog
{
    public static IReadOnlyList<KeywordFilterOption> Periods { get; } =
    [new("now 1-d", "24 giờ qua"), new("now 7-d", "7 ngày qua"), new("today 1-m", "30 ngày qua"),
        new("today 3-m", "90 ngày qua"), new("today 12-m", "12 tháng qua")];

    // Danh mục Google Trends, không dùng videoCategoryId của YouTube.
    public static IReadOnlyList<KeywordFilterOption> Categories { get; } =
    [new("0", "Tất cả danh mục"), new("71", "Ẩm thực & đồ uống"), new("3", "Nghệ thuật & giải trí"),
        new("8", "Trò chơi"), new("18", "Mua sắm"), new("20", "Thể thao"), new("67", "Du lịch"),
        new("45", "Sức khỏe"), new("958", "Việc làm & giáo dục"), new("5", "Máy tính & điện tử")];

    public static bool Supported(string platform) => platform == "youtube";

    public static string Hint(string platform) => platform switch
    {
        "youtube" => "Google Trends · Tìm kiếm YouTube. Mức quan tâm 0–100 là chỉ số tương đối, không phải số lượt tìm kiếm. Tăng trưởng do nguồn trả so với kỳ trước tương ứng; thiếu dữ liệu hiển thị —. Đột phá là nhãn của nguồn.",
        "tiktok" => "Chưa có nguồn tích hợp cho truy vấn tìm kiếm liên quan trên TikTok. Keyword Insights của Creative Center đo từ khóa trong quảng cáo, không phải lượng tìm kiếm; xem nguồn để nghiên cứu riêng.",
        "douyin" or "bilibili" => "Chưa có nguồn tích hợp cho truy vấn liên quan và tăng trưởng tìm kiếm. Bảng từ khóa hot hiện có ở tab Xu hướng không tương đương báo cáo này.",
        "facebook" or "instagram" => "Chưa có nguồn tích hợp cung cấp truy vấn liên quan, mức quan tâm và tăng trưởng tìm kiếm cho nền tảng này. App không thay bằng số liệu Google hoặc lượt xem bài đăng.",
        _ => "Nền tảng này chưa được hỗ trợ."
    };

    public static string SourceUrl(KeywordFilter filter) => filter.Platform switch
    {
        "youtube" => "https://trends.google.com/trends/explore?" + JsonX.Query(new Dictionary<string, string?>
        {
            ["q"] = filter.Keyword, ["geo"] = filter.Region, ["date"] = filter.Period,
            ["cat"] = filter.Category.ToString(CultureInfo.InvariantCulture), ["gprop"] = "youtube", ["hl"] = "vi"
        }),
        "tiktok" => "https://ads.tiktok.com/business/creativecenter/keyword-insights/pc/en",
        "facebook" => "https://business.facebook.com/",
        "instagram" => "https://www.instagram.com/",
        "douyin" => "https://www.douyin.com/hot",
        "bilibili" => "https://www.bilibili.com/v/popular/rank/all",
        _ => PlatformRegistry.Find(filter.Platform)?.Domains.FirstOrDefault() is { } domain
            ? "https://" + domain + "/" : throw new ArgumentException("Nền tảng không hợp lệ.")
    };
}

/// <summary>Đọc widget công khai Google Trends; không dùng token/cookie tài khoản YouTube cho host Google Trends.</summary>
[Service]
public sealed class KeywordAnalysisService(CrawlHttp http)
{
    private readonly ConcurrentDictionary<KeywordFilter, KeywordAnalysisResult> _cache = new();
    private readonly ConcurrentDictionary<string, (DateTimeOffset At, IReadOnlyList<TrendingSearch> Items)> _trending = new();
    private const string Base = "https://trends.google.com/trends/api/";

    public async Task<KeywordAnalysisResult> GetAsync(KeywordFilter filter, bool refresh, CancellationToken ct)
    {
        if (!KeywordAnalysisCatalog.Supported(filter.Platform)) throw new NotSupportedException(KeywordAnalysisCatalog.Hint(filter.Platform));
        filter = filter with { Keyword = filter.Keyword.Trim() };
        if (filter.Keyword.Length is 0 or > 200) throw new ArgumentException("Nhập từ khóa từ 1 đến 200 ký tự.");
        if (filter.Region.Length != 0 && !TrendCatalog.RegionNames.ContainsKey(filter.Region)) throw new ArgumentException("Khu vực không hợp lệ.");
        if (!KeywordAnalysisCatalog.Periods.Any(p => p.Value == filter.Period)
            || !KeywordAnalysisCatalog.Categories.Any(c => c.Value == filter.Category.ToString(CultureInfo.InvariantCulture)))
            throw new ArgumentException("Khoảng thời gian hoặc danh mục không hợp lệ.");
        var now = DateTimeOffset.UtcNow;
        if (!refresh && _cache.TryGetValue(filter, out var cached) && now - cached.FetchedAt < TimeSpan.FromMinutes(30))
            return cached with { FromCache = true };

        var request = new JsonObject
        {
            ["comparisonItem"] = new JsonArray(new JsonObject { ["keyword"] = filter.Keyword, ["time"] = filter.Period, ["geo"] = filter.Region }),
            ["category"] = filter.Category, ["property"] = "youtube"
        };
        var explore = await ReadAsync("explore", new() { ["hl"] = "en-US", ["tz"] = "-420", ["req"] = request.ToJsonString() }, ct);
        if (explore["widgets"] is not JsonArray widgets) throw InvalidResponse();
        var widget = widgets.OfType<JsonObject>().FirstOrDefault(w => JsonX.Str(w, "id")?.StartsWith("RELATED_QUERIES", StringComparison.Ordinal) == true);
        if (widget is null) return new(filter, [], [], now);
        if (widget["request"] is not JsonObject widgetRequest || JsonX.Str(widget, "token") is not { } token) throw InvalidResponse();
        var data = await ReadAsync("widgetdata/relatedsearches", new()
        {
            ["hl"] = "en-US", ["tz"] = "-420", ["req"] = widgetRequest.ToJsonString(), ["token"] = token
        }, ct);
        if (JsonX.At(data, "default", "rankedList") is not JsonArray lists) throw InvalidResponse();
        var top = ReadList(lists, 0, false);
        var rising = ReadList(lists, 1, true);
        // Hai bảng có thể không cùng tập truy vấn; không suy diễn tăng trưởng cho mục chỉ có ở Top.
        var growth = rising.GroupBy(r => r.Query, StringComparer.OrdinalIgnoreCase).ToDictionary(g => g.Key, g => g.First(), StringComparer.OrdinalIgnoreCase);
        var scores = top.GroupBy(r => r.Query, StringComparer.OrdinalIgnoreCase).ToDictionary(g => g.Key, g => g.First().Interest, StringComparer.OrdinalIgnoreCase);
        top = top.Select(r => growth.TryGetValue(r.Query, out var g) ? r with { Growth = g.Growth, Breakout = g.Breakout } : r).ToList();
        rising = rising.Select(r => scores.TryGetValue(r.Query, out var score) ? r with { Interest = score } : r).ToList();
        var result = new KeywordAnalysisResult(filter, top, rising, DateTimeOffset.UtcNow);
        foreach (var key in _cache.Where(p => now - p.Value.FetchedAt >= TimeSpan.FromMinutes(30)).Select(p => p.Key)) _cache.TryRemove(key, out _);
        if (_cache.Count >= 64) _cache.Clear();
        _cache[filter] = result;
        return result;
    }

    /// <summary>
    /// Tìm kiếm thịnh hành 24 giờ qua theo khu vực (RSS "Daily Search Trends" của Google Trends): đo tìm kiếm Google nói chung, không riêng YouTube.
    /// Nguồn không có bảng tuần/tháng qua RSS. Giữ 30 phút.
    /// </summary>
    public async Task<IReadOnlyList<TrendingSearch>> TrendingSearchesAsync(string region, bool refresh, CancellationToken ct)
    {
        region = region.ToUpperInvariant();
        if (!TrendCatalog.RegionNames.ContainsKey(region)) throw new ArgumentException("Khu vực không hợp lệ.");
        if (!refresh && _trending.TryGetValue(region, out var hit) && DateTimeOffset.UtcNow - hit.At < TimeSpan.FromMinutes(30)) return hit.Items;

        var body = await http.GetStringAsync("google", $"https://trends.google.com/trending/rss?geo={region}",
            new Dictionary<string, string> { ["Accept"] = "application/rss+xml, application/xml" }, ct: ct);
        System.Xml.Linq.XDocument doc;
        try
        {
            doc = System.Xml.Linq.XDocument.Parse(body);
        }
        catch (System.Xml.XmlException)
        {
            throw new ProviderException("google", ProviderErrorKind.BadResponse, "Google Trends trả RSS không đọc được; thử lại sau.");
        }

        System.Xml.Linq.XNamespace ht = "https://trends.google.com/trending/rss";
        var items = doc.Descendants("item").Select(i =>
        {
            var query = ((string?)i.Element("title"))?.Trim() ?? "";
            var news = i.Elements(ht + "news_item").FirstOrDefault();
            return new TrendingSearch(query, ((string?)i.Element(ht + "approx_traffic"))?.Trim(),
                DateTimeOffset.TryParse((string?)i.Element("pubDate"), CultureInfo.InvariantCulture, DateTimeStyles.None, out var at) ? at : null,
                "https://trends.google.com/trends/explore?" + JsonX.Query(new Dictionary<string, string?> { ["q"] = query, ["geo"] = region, ["date"] = "now 1-d" }),
                ((string?)news?.Element(ht + "news_item_title"))?.Trim(), ((string?)news?.Element(ht + "news_item_url"))?.Trim());
        }).Where(t => t.Query.Length > 0).ToList();
        _trending[region] = (DateTimeOffset.UtcNow, items);
        return items;
    }

    private async Task<JsonNode> ReadAsync(string endpoint, Dictionary<string, string?> parameters, CancellationToken ct)
    {
        var body = await http.GetStringAsync("youtube", Base + endpoint + "?" + JsonX.Query(parameters),
            new Dictionary<string, string> { ["Referer"] = "https://trends.google.com/", ["Accept"] = "application/json" }, ct: ct);
        body = body.TrimStart();
        if (body.StartsWith(")]}'", StringComparison.Ordinal)) body = body[4..].TrimStart(',', '\r', '\n', ' ');
        return CrawlHttp.ParseJson("youtube", body);
    }

    private static List<KeywordQueryRow> ReadList(JsonArray lists, int index, bool rising)
    {
        if (lists.Count <= index) return [];
        if (lists[index]?["rankedKeyword"] is not JsonArray values) throw InvalidResponse();
        var rows = new List<KeywordQueryRow>();
        foreach (var value in values)
        {
            if (JsonX.Str(value, "query") is not { } query) throw InvalidResponse();
            var number = JsonX.Double(value, "value");
            var breakout = rising && string.Equals(JsonX.Str(value, "formattedValue"), "Breakout", StringComparison.OrdinalIgnoreCase);
            if (number is { } n && (!double.IsFinite(n) || !rising && (n < 0 || n > 100))) throw InvalidResponse();
            rows.Add(new(query, !rising && number is { } score ? (int)score : null, rising && !breakout ? number : null, breakout));
        }
        return rows;
    }

    private static ProviderException InvalidResponse() => new("youtube", ProviderErrorKind.BadResponse,
        "Google Trends trả cấu trúc khác dự kiến. Không thể hiển thị số liệu; hãy mở nguồn hoặc thử lại sau.");
}
