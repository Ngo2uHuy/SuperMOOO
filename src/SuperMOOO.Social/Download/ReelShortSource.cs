using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using SuperMOOO.Social.Crawlers;

namespace SuperMOOO.Social.Download;

[Service]
public sealed class ReelShortSource(INetworkRouter router)
{
    private const int MaxPageBytes = 6 * 1024 * 1024;
    private static readonly TimeSpan RegexTimeout = TimeSpan.FromSeconds(2);
    private static readonly Regex NextData = new("<script\\b[^>]*\\bid=[\"']__NEXT_DATA__[\"'][^>]*>(.*?)</script>",
        RegexOptions.Singleline | RegexOptions.IgnoreCase, RegexTimeout);
    private static readonly Regex Links = new("\\bhref=[\"']([^\"']+)[\"']", RegexOptions.IgnoreCase, RegexTimeout);

    public static bool Handles(string url) => Uri.TryCreate(url, UriKind.Absolute, out var uri) && IsPageHost(uri);

    public async Task<ResolvedPlatformVideo> ResolveAsync(string url, CancellationToken ct)
    {
        var page = await ReadPageAsync(url, ct);
        using var json = ParsePage(page.Html);
        var props = PageProps(json);
        var data = props.GetProperty("data");
        if (PageKind(page.Uri) != "episodes")
            throw new DownloadException("Liên kết ReelShort là cả bộ phim. Dùng Danh sách tập rồi chọn các tập công khai để tải.");
        var serial = Number(data, "serial_number");
        var paidStart = Number(data, "paid_start");
        if (paidStart > 0 && serial >= paidStart)
            throw new DownloadException("Tập ReelShort này bị khóa/trả phí. Chỉ hỗ trợ các tập công khai không cần đăng nhập.");
        var media = Text(data, "video_url");
        if (!IsMediaUrl(media))
            throw new DownloadException("ReelShort không trả luồng video công khai cho tập này; tập có thể bị khóa hoặc chỉ xem trong ứng dụng.");
        var title = Text(data, "book_title") ?? "ReelShort";
        if (serial is not null) title += $" — Tập {serial}";
        var duration = Number(data, "duration");
        var extra = new Dictionary<string, string> { ["access"] = "public", ["series"] = Text(data, "book_title") ?? "" };
        if (serial is not null) extra["episode"] = serial.Value.ToString(CultureInfo.InvariantCulture);
        var info = new RemoteMediaInfo(page.Uri.AbsoluteUri, "reelshort", Text(data, "chapter_id"), title, "ReelShort",
            duration is > 0 and < 86400 ? TimeSpan.FromSeconds(duration.Value) : null, Text(data, "video_pic") ?? Text(data, "book_pic"), extra);
        return new ResolvedPlatformVideo(info, media!, new Dictionary<string, string>
        {
            ["User-Agent"] = CrawlHttp.DesktopAgent, ["Referer"] = page.Uri.AbsoluteUri
        });
    }

    public async Task<IReadOnlyList<CatalogEntry>> ListAsync(string url, int limit, CancellationToken ct)
    {
        var uri = PageUri(url);
        if (PageKind(uri) == "episodes")
        {
            var selected = (await ResolveAsync(url, ct)).Info;
            return [new CatalogEntry(selected.Url, selected.Title ?? "ReelShort", selected.Duration, selected.ThumbnailUrl, selected.Author)];
        }
        var page = await ReadPageAsync(url, ct);
        using var json = ParsePage(page.Html);
        var data = PageProps(json).GetProperty("data");
        var bookId = Text(data, "book_id");
        var title = Text(data, "book_title") ?? "ReelShort";
        var paidStart = Number(data, "paid_start");
        if (string.IsNullOrWhiteSpace(bookId) || !data.TryGetProperty("online_base", out var episodes) || episodes.ValueKind != JsonValueKind.Array)
            throw new DownloadException("ReelShort không trả danh sách tập công khai của bộ phim này.");
        if (paidStart is not > 0 && Number(data, "is_paid") != 0)
            throw new DownloadException("Không xác định được các tập ReelShort miễn phí; mở liên kết của từng tập công khai.");

        // Chỉ dùng liên kết mà trang thật công bố; không suy đoán chapter ID hoặc gọi API mở khóa.
        var links = Links.Matches(page.Html).Select(m => WebUtility.HtmlDecode(m.Groups[1].Value))
            .Select(href => Uri.TryCreate(page.Uri, href, out var link) ? link : null)
            .Where(link => link is not null && IsPageHost(link) && PageKind(link) == "episodes")
            .Select(link => link!).DistinctBy(link => link.AbsolutePath).ToArray();
        List<CatalogEntry> entries = [];
        foreach (var episode in episodes.EnumerateArray())
        {
            var serial = Number(episode, "serial_number");
            var chapterId = Text(episode, "chapter_id");
            if (serial is null or < 0 || string.IsNullOrWhiteSpace(chapterId) || Number(episode, "status") != 1
                || paidStart > 0 && serial >= paidStart) continue;
            var link = links.FirstOrDefault(link => link.AbsolutePath.EndsWith($"-{bookId}-{chapterId}", StringComparison.Ordinal));
            if (link is null) continue;
            var published = Number(episode, "publish_at");
            entries.Add(new CatalogEntry(link.AbsoluteUri, $"{title} — Tập {serial}", null,
                Text(episode, "video_pic") ?? Text(data, "book_pic"), "ReelShort",
                published is > 0 and < 253402300800 ? DateTimeOffset.FromUnixTimeSeconds(published.Value).UtcDateTime : null));
            if (entries.Count >= Math.Clamp(limit, 1, VideoCatalogService.MaxEntries)) break;
        }
        if (entries.Count == 0)
            throw new DownloadException("Bộ phim ReelShort này không có tập công khai để tải. Các tập khóa/trả phí không được liệt kê.");
        return entries;
    }

    private async Task<(Uri Uri, string Html)> ReadPageAsync(string url, CancellationToken ct)
    {
        var uri = PageUri(url);
        using var handler = router.CreateHandler();
        if (handler is not SocketsHttpHandler sockets)
            throw new DownloadException("Cấu hình mạng hiện tại không hỗ trợ đọc ReelShort an toàn.");
        sockets.AllowAutoRedirect = false;
        sockets.UseCookies = false;
        using var client = new HttpClient(handler, disposeHandler: false) { Timeout = Timeout.InfiniteTimeSpan };
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromSeconds(30));
        try
        {
            for (var redirect = 0; redirect <= 4; redirect++)
            {
                using var request = new HttpRequestMessage(HttpMethod.Get, uri);
                request.Headers.TryAddWithoutValidation("User-Agent", CrawlHttp.DesktopAgent);
                using var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, timeout.Token);
                if ((int)response.StatusCode is >= 300 and < 400)
                {
                    if (response.Headers.Location is not { } location || redirect == 4)
                        throw new DownloadException("ReelShort chuyển hướng quá nhiều hoặc không trả địa chỉ hợp lệ.");
                    uri = PageUri(new Uri(uri, location).AbsoluteUri);
                    continue;
                }
                if (!response.IsSuccessStatusCode)
                    throw new DownloadException($"Không đọc được trang ReelShort (HTTP {(int)response.StatusCode}). Trang có thể bị giới hạn theo mạng hoặc khu vực.");
                if (response.Content.Headers.ContentLength > MaxPageBytes)
                    throw new DownloadException("Trang ReelShort vượt giới hạn dung lượng cho phép.");
                await using var stream = await response.Content.ReadAsStreamAsync(timeout.Token);
                using var body = new MemoryStream();
                var buffer = new byte[16 * 1024];
                int count;
                while ((count = await stream.ReadAsync(buffer, timeout.Token)) > 0)
                {
                    if (body.Length + count > MaxPageBytes)
                        throw new DownloadException("Trang ReelShort vượt giới hạn dung lượng cho phép.");
                    body.Write(buffer, 0, count);
                }
                return (uri, Encoding.UTF8.GetString(body.GetBuffer(), 0, (int)body.Length));
            }
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        {
            throw new DownloadException("Hết thời gian chờ trang ReelShort.");
        }
        catch (HttpRequestException ex)
        {
            throw new DownloadException($"Không kết nối được ReelShort: {ex.Message}");
        }
        throw new DownloadException("Không đọc được trang ReelShort.");
    }

    private static JsonDocument ParsePage(string html)
    {
        var match = NextData.Match(html);
        if (!match.Success) throw new DownloadException("Trang ReelShort không có dữ liệu tập; trang có thể đã thay đổi hoặc đang chặn truy cập.");
        try { return JsonDocument.Parse(match.Groups[1].Value); }
        catch (JsonException) { throw new DownloadException("Dữ liệu trang ReelShort không hợp lệ."); }
    }

    private static JsonElement PageProps(JsonDocument json)
    {
        if (json.RootElement.ValueKind != JsonValueKind.Object || !json.RootElement.TryGetProperty("props", out var props) || props.ValueKind != JsonValueKind.Object
            || !props.TryGetProperty("pageProps", out var page) || page.ValueKind != JsonValueKind.Object
            || !page.TryGetProperty("data", out var data) || data.ValueKind != JsonValueKind.Object)
            throw new DownloadException("ReelShort không trả thông tin bộ phim/tập này.");
        if (Number(page, "web_prohibit") != 0)
            throw new DownloadException("ReelShort không cho phép xem nội dung này trên web.");
        return page;
    }

    private static Uri PageUri(string url)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) || !IsPageHost(uri) || PageKind(uri) is not ("movie" or "episodes"))
            throw new DownloadException("Dán liên kết HTTPS của bộ phim hoặc tập trên www.reelshort.com (movie/… hoặc episodes/…).");
        return uri;
    }

    private static bool IsPageHost(Uri uri) => uri.Scheme == Uri.UriSchemeHttps && uri.IsDefaultPort && string.IsNullOrEmpty(uri.UserInfo)
        && (uri.IdnHost.Equals("www.reelshort.com", StringComparison.OrdinalIgnoreCase) || uri.IdnHost.Equals("reelshort.com", StringComparison.OrdinalIgnoreCase));

    private static string? PageKind(Uri uri)
    {
        var segments = uri.AbsolutePath.Split('/', StringSplitOptions.RemoveEmptyEntries);
        return segments.Length >= 2 && segments[^2] is "movie" or "episodes" ? segments[^2] : null;
    }

    private static bool IsMediaUrl(string? url) => Uri.TryCreate(url, UriKind.Absolute, out var uri)
        && uri.Scheme == Uri.UriSchemeHttps && uri.IsDefaultPort && string.IsNullOrEmpty(uri.UserInfo)
        && (uri.IdnHost.EndsWith(".crazymaplestudios.com", StringComparison.OrdinalIgnoreCase) || uri.IdnHost.EndsWith(".reelshort.com", StringComparison.OrdinalIgnoreCase))
        && (uri.AbsolutePath.EndsWith(".m3u8", StringComparison.OrdinalIgnoreCase) || uri.AbsolutePath.EndsWith(".mp4", StringComparison.OrdinalIgnoreCase));

    private static string? Text(JsonElement value, string name) => value.ValueKind == JsonValueKind.Object
        && value.TryGetProperty(name, out var property) && property.ValueKind == JsonValueKind.String ? property.GetString() : null;

    private static long? Number(JsonElement value, string name) => value.ValueKind == JsonValueKind.Object
        && value.TryGetProperty(name, out var property) && property.ValueKind == JsonValueKind.Number && property.TryGetInt64(out var number) ? number : null;
}
