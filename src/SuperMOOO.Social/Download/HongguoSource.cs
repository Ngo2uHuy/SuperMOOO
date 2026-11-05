using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Xml;
using SuperMOOO.Social.Crawlers;

namespace SuperMOOO.Social.Download;

[Service]
public sealed class HongguoSource(INetworkRouter router)
{
    private const int MaxPageBytes = 4 * 1024 * 1024;
    private static readonly TimeSpan RegexTimeout = TimeSpan.FromSeconds(2);
    private const string MissingStream = "Hongguo không công khai luồng video của tập này trên web. Chỉ tải được tập có video công khai; các tập yêu cầu ứng dụng chưa được hỗ trợ.";

    public static bool Handles(string url) => Uri.TryCreate(url, UriKind.Absolute, out var uri)
        && uri.Scheme == Uri.UriSchemeHttps && IsHost(uri) && uri.IsDefaultPort && uri.UserInfo.Length == 0;

    public async Task<ResolvedPlatformVideo> ResolveAsync(string url, CancellationToken ct)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromSeconds(40));
        var page = await ReadPlayerAsync(url, timeout.Token);
        return ReadVideo(page.Url, page.Html) ?? throw new NotSupportedException(MissingStream);
    }

    public async Task<IReadOnlyList<CatalogEntry>> ListAsync(string url, int limit, CancellationToken ct)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromSeconds(60));
        var page = await ReadPlayerAsync(url, timeout.Token);
        var series = SeriesId(page.Url);
        var candidates = new List<Uri> { page.Url };
        // Chỉ theo liên kết tập mà trang thực sự xuất ra, không đoán endpoint của các tập khóa.
        foreach (Match match in Regex.Matches(page.Html, "href=[\"'](?<url>/player/[^\"']+)[\"']", RegexOptions.IgnoreCase, RegexTimeout))
        {
            var candidate = new Uri(page.Url, WebUtility.HtmlDecode(match.Groups["url"].Value));
            if (IsPlayer(candidate) && SeriesId(candidate) == series && !candidates.Contains(candidate))
                candidates.Add(candidate);
        }
        var results = new List<CatalogEntry>();
        foreach (var candidate in candidates.Take(20))
        {
            timeout.Token.ThrowIfCancellationRequested();
            var html = candidate == page.Url ? page.Html : await ReadPageAsync(candidate, timeout.Token);
            var video = ReadVideo(candidate, html);
            if (video is null) continue;
            var info = video.Info;
            DateTime? published = info.Extra.TryGetValue("upload_date", out var date)
                && DateTime.TryParseExact(date, "yyyyMMdd", CultureInfo.InvariantCulture, DateTimeStyles.None, out var value) ? value : null;
            results.Add(new CatalogEntry(info.Url, info.Title ?? "Hongguo", info.Duration, info.ThumbnailUrl, info.Author, published));
            if (results.Count >= Math.Clamp(limit, 1, VideoCatalogService.MaxEntries)) break;
        }
        if (results.Count == 0) throw new NotSupportedException(MissingStream);
        return results;
    }

    private async Task<(Uri Url, string Html)> ReadPlayerAsync(string url, CancellationToken ct)
    {
        if (!Handles(url)) throw new ArgumentException("Nhập liên kết HTTPS từ hongguoduanju.com.");
        var uri = new Uri(url);
        if (!IsPlayer(uri) && uri.AbsolutePath.TrimEnd('/') != "/detail")
            throw new NotSupportedException("Dán liên kết trang phim /detail?series_id=… hoặc trang tập /player/… từ hongguoduanju.com.");
        var html = await ReadPageAsync(uri, ct);
        if (IsPlayer(uri)) return (uri, html);
        var seriesMatch = Regex.Match(uri.Query, "(?:^\\?|&)series_id=(?<id>[0-9]+)(?:&|$)", RegexOptions.None, RegexTimeout);
        if (!seriesMatch.Success) throw new ArgumentException("Liên kết Hongguo thiếu series_id hợp lệ.");
        var series = seriesMatch.Groups["id"].Value;
        foreach (Match match in Regex.Matches(html, "href=[\"'](?<url>/player/[^\"']+)[\"']", RegexOptions.IgnoreCase, RegexTimeout))
        {
            var player = new Uri(uri, WebUtility.HtmlDecode(match.Groups["url"].Value));
            if (IsPlayer(player) && SeriesId(player) == series)
                return (player, await ReadPageAsync(player, ct));
        }
        throw new NotSupportedException(MissingStream);
    }

    private async Task<string> ReadPageAsync(Uri uri, CancellationToken ct)
    {
        using var request = new HttpRequestMessage(HttpMethod.Get, uri);
        request.Headers.TryAddWithoutValidation("User-Agent", CrawlHttp.DesktopAgent);
        using var handler = router.CreateHandler();
        if (handler is not SocketsHttpHandler sockets)
            throw new DownloadException("Tuyến mạng không hỗ trợ kết nối Hongguo an toàn.");
        sockets.AllowAutoRedirect = false;
        sockets.UseCookies = false;
        using var client = new HttpClient(handler, disposeHandler: false) { Timeout = Timeout.InfiniteTimeSpan };
        using var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct);
        response.EnsureSuccessStatusCode();
        if (response.RequestMessage?.RequestUri is not { } final || !Handles(final.AbsoluteUri))
            throw new NotSupportedException("Hongguo chuyển tới trang ngoài miền được hỗ trợ.");
        if (response.Content.Headers.ContentLength > MaxPageBytes)
            throw new InvalidOperationException("Trang Hongguo vượt giới hạn kích thước cho phép.");
        await using var source = await response.Content.ReadAsStreamAsync(ct);
        using var buffer = new MemoryStream();
        var bytes = new byte[16384];
        int read;
        while ((read = await source.ReadAsync(bytes, ct)) != 0)
        {
            if (buffer.Length + read > MaxPageBytes)
                throw new InvalidOperationException("Trang Hongguo vượt giới hạn kích thước cho phép.");
            buffer.Write(bytes, 0, read);
        }
        return Encoding.UTF8.GetString(buffer.GetBuffer(), 0, (int)buffer.Length);
    }

    private static ResolvedPlatformVideo? ReadVideo(Uri page, string html)
    {
        foreach (Match script in Regex.Matches(html, "<script\\b[^>]*\\btype=[\"']application/ld\\+json[\"'][^>]*>(?<json>.*?)</script>",
                     RegexOptions.IgnoreCase | RegexOptions.Singleline, RegexTimeout))
        {
            using var document = JsonDocument.Parse(script.Groups["json"].Value);
            foreach (var item in Objects(document.RootElement))
            {
                if (Text(item, "@type") != "VideoObject") continue;
                var contentUrl = Text(item, "contentUrl");
                if (!Uri.TryCreate(contentUrl, UriKind.Absolute, out var media) || !Handles(media.AbsoluteUri)
                    || !Regex.IsMatch(media.AbsolutePath, "^/video/public/[0-9]+/[0-9]+p\\.mp4$", RegexOptions.None, RegexTimeout)) continue;
                var extra = new Dictionary<string, string> { ["availability"] = "public", ["ext"] = "mp4" };
                if (DateTimeOffset.TryParse(Text(item, "uploadDate"), CultureInfo.InvariantCulture, DateTimeStyles.None, out var date))
                    extra["upload_date"] = date.ToString("yyyyMMdd", CultureInfo.InvariantCulture);
                if (item.TryGetProperty("height", out var height) && height.TryGetInt32(out var pixels))
                    extra["height"] = pixels.ToString(CultureInfo.InvariantCulture);
                TimeSpan? duration = null;
                if (Text(item, "duration") is { } rawDuration)
                {
                    try { duration = XmlConvert.ToTimeSpan(rawDuration); }
                    catch (FormatException) { /* Metadata thời lượng không quyết định khả năng tải. */ }
                }
                var thumbnail = Text(item, "image");
                if (thumbnail is null && item.TryGetProperty("thumbnailUrl", out var thumbs)
                    && thumbs.ValueKind == JsonValueKind.Array && thumbs.GetArrayLength() > 0 && thumbs[0].ValueKind == JsonValueKind.String)
                    thumbnail = thumbs[0].GetString();
                var info = new RemoteMediaInfo(page.AbsoluteUri, "hongguo", media.Segments[^2].TrimEnd('/'),
                    Text(item, "name"), "Hongguo", duration, thumbnail, extra);
                return new ResolvedPlatformVideo(info, media.AbsoluteUri, new Dictionary<string, string>
                {
                    ["User-Agent"] = CrawlHttp.DesktopAgent, ["Referer"] = page.AbsoluteUri
                });
            }
        }
        return null;
    }

    private static IEnumerable<JsonElement> Objects(JsonElement root)
    {
        if (root.ValueKind == JsonValueKind.Array)
        {
            foreach (var child in root.EnumerateArray())
                if (child.ValueKind == JsonValueKind.Object) yield return child;
        }
        else if (root.ValueKind == JsonValueKind.Object)
        {
            yield return root;
            if (root.TryGetProperty("@graph", out var graph) && graph.ValueKind == JsonValueKind.Array)
                foreach (var child in graph.EnumerateArray())
                    if (child.ValueKind == JsonValueKind.Object) yield return child;
        }
    }

    private static string? Text(JsonElement item, string name) => item.TryGetProperty(name, out var value)
        && value.ValueKind == JsonValueKind.String ? value.GetString() : null;

    private static bool IsHost(Uri uri) => uri.Host.Equals("hongguoduanju.com", StringComparison.OrdinalIgnoreCase)
        || uri.Host.Equals("www.hongguoduanju.com", StringComparison.OrdinalIgnoreCase);

    private static bool IsPlayer(Uri uri) => Handles(uri.AbsoluteUri)
        && Regex.IsMatch(uri.AbsolutePath, "^/player/[0-9]+(?:/[0-9]+)?/?$", RegexOptions.None, RegexTimeout);

    private static string SeriesId(Uri uri) => uri.Segments[2].TrimEnd('/');
}
