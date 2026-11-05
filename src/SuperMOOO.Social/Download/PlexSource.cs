using System.Globalization;
using System.Net;
using System.Text.RegularExpressions;
using System.Xml;
using System.Xml.Linq;
using SuperMOOO.Social.Platforms;

namespace SuperMOOO.Social.Download;

[Service]
public sealed class PlexSource(INetworkRouter router, ISettingsStore settings, ISecretStore secrets,
    IToolLocator tools, IProcessRunner runner, IRuntimeResources resources)
{
    public static bool Handles(string url) => Uri.TryCreate(url, UriKind.Absolute, out var uri)
        && (uri.Host.Equals("app.plex.tv", StringComparison.OrdinalIgnoreCase)
            || Regex.IsMatch(uri.AbsolutePath, @"^/library/metadata/\d+(?:/children)?/?$", RegexOptions.CultureInvariant));

    public static Uri ValidateServer(string value)
    {
        if (!Uri.TryCreate(value.Trim(), UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https")
            || uri.UserInfo.Length != 0 || uri.Query.Length != 0 || uri.Fragment.Length != 0 || uri.AbsolutePath != "/"
            || uri.Host.Equals("plex.tv", StringComparison.OrdinalIgnoreCase) || uri.Host.EndsWith(".plex.tv", StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("Nhập địa chỉ gốc của Plex Media Server, ví dụ http://127.0.0.1:32400; không phải dịch vụ phim plex.tv.");
        return uri;
    }

    internal HttpClient CreateClient()
    {
        var handler = router.CreateHandler();
        if (handler is not SocketsHttpHandler sockets) { handler.Dispose(); throw new DownloadException("Tuyến mạng không hỗ trợ kết nối Plex an toàn."); }
        sockets.AllowAutoRedirect = false;
        sockets.UseCookies = false;
        return new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
    }

    private async Task<string> TokenAsync(CancellationToken ct) =>
        await secrets.GetAsync(PlatformSecrets.Key("plex", "token"), ct) is { Length: > 0 } token ? token
            : throw new DownloadException("Nhập token Plex tại Cài đặt → Nền tảng → Plex → token. Token chỉ gửi đến server đã lưu ở màn Tải video.");

    private static HttpRequestMessage Request(Uri uri, string token)
    {
        var request = new HttpRequestMessage(HttpMethod.Get, uri);
        request.Headers.TryAddWithoutValidation("X-Plex-Token", token);
        request.Headers.TryAddWithoutValidation("X-Plex-Product", "SuperMOOO");
        request.Headers.TryAddWithoutValidation("X-Plex-Client-Identifier", "SuperMOOO-download");
        return request;
    }

    private static async Task<XElement> XmlAsync(HttpClient client, Uri uri, string token, CancellationToken ct)
    {
        using var request = Request(uri, token);
        using var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct);
        Check(response);
        await response.Content.LoadIntoBufferAsync(4 * 1024 * 1024, ct);
        using var reader = XmlReader.Create(new StringReader(await response.Content.ReadAsStringAsync(ct)),
            new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null, MaxCharactersInDocument = 4 * 1024 * 1024 });
        try { return XElement.Load(reader); }
        catch (XmlException) { throw new DownloadException("Server không trả metadata Plex hợp lệ."); }
    }

    private static void Check(HttpResponseMessage response)
    {
        if (!response.IsSuccessStatusCode)
            throw new DownloadException($"Plex trả HTTP {(int)response.StatusCode}. Kiểm tra địa chỉ server, token và quyền tải; chuyển hướng sang server khác không được theo tự động.");
    }

    private async Task<(Uri Server, string Key, string Token)> TargetAsync(string url, HttpClient client, CancellationToken ct)
    {
        var server = ValidateServer(settings.Get<PlexDownloadSettings>("download.plex").ServerUrl);
        var input = new Uri(url);
        var token = await TokenAsync(ct);
        string key;
        if (input.Host.Equals("app.plex.tv", StringComparison.OrdinalIgnoreCase))
        {
            var fragment = Uri.UnescapeDataString(input.Fragment);
            var match = Regex.Match(fragment, @"/server/([A-Za-z0-9]+)/.*?(?:key=)(/library/metadata/\d+)", RegexOptions.CultureInvariant);
            if (!match.Success) throw new DownloadException("Dùng link chi tiết phim/tập trên Plex Web hoặc link /library/metadata/ID của server.");
            var identity = await XmlAsync(client, new Uri(server, "identity"), token, ct);
            if ((string?)identity.Attribute("machineIdentifier") != match.Groups[1].Value)
                throw new DownloadException("Link Plex thuộc server khác với địa chỉ đã lưu.");
            key = match.Groups[2].Value;
        }
        else
        {
            if (input.GetLeftPart(UriPartial.Authority) != server.GetLeftPart(UriPartial.Authority) || input.Query.Length > 0 || input.Fragment.Length > 0)
                throw new DownloadException("Link Plex phải thuộc đúng server đã lưu và không chứa token trong URL.");
            key = input.AbsolutePath.TrimEnd('/');
        }
        return (server, key, token);
    }

    public async Task<ResolvedPlatformVideo> ResolveAsync(string url, CancellationToken ct)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromSeconds(30));
        using var client = CreateClient();
        var (server, key, token) = await TargetAsync(url, client, timeout.Token);
        var data = await XmlAsync(client, new Uri(server, key), token, timeout.Token);
        var videos = data.Elements("Video").Take(2).ToArray();
        var video = videos.Length == 1 ? videos[0] : null;
        if (video is null) throw new DownloadException("Link Plex là thư mục/series. Bấm Xem thông tin và chọn một tập để tải.");
        var media = video.Element("Media");
        var parts = media?.Elements("Part").ToArray() ?? [];
        if (parts.Length != 1) throw new DownloadException("Hiện hỗ trợ video Plex gồm một file nguồn; mục này có nhiều phần hoặc không có file tải.");
        var partKey = (string?)parts[0].Attribute("key") ?? "";
        if (!Regex.IsMatch(partKey, @"^/library/parts/\d+/\d+/file\.[A-Za-z0-9]+$", RegexOptions.CultureInvariant))
            throw new DownloadException("Plex không trả file nguồn trực tiếp có thể tải.");
        var title = (string?)video.Attribute("title") ?? "Video Plex";
        if ((string?)video.Attribute("grandparentTitle") is { } series) title = series + " - " + title;
        var duration = double.TryParse((string?)video.Attribute("duration"), NumberStyles.Float, CultureInfo.InvariantCulture, out var ms)
            && double.IsFinite(ms) && ms > 0 && ms < 86400000 ? TimeSpan.FromMilliseconds(ms) : (TimeSpan?)null;
        var id = (string?)video.Attribute("ratingKey") ?? "";
        if (!Regex.IsMatch(id, @"^\d+$")) throw new DownloadException("ID video Plex không hợp lệ.");
        var info = new RemoteMediaInfo(url, "plex", id, title, null, duration, null,
            new Dictionary<string, string> { ["extension"] = Path.GetExtension(partKey) });
        return new(info, new Uri(server, partKey + "?download=1").AbsoluteUri,
            new Dictionary<string, string> { ["X-Plex-Token"] = token });
    }

    public async Task<IReadOnlyList<CatalogEntry>> ListAsync(string url, int limit, CancellationToken ct)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromSeconds(30));
        using var client = CreateClient();
        var (server, key, token) = await TargetAsync(url, client, timeout.Token);
        var data = await XmlAsync(client, new Uri(server, key), token, timeout.Token);
        if (!data.Elements("Video").Any() && !key.EndsWith("/children", StringComparison.Ordinal))
            data = await XmlAsync(client, new Uri(server, key.TrimEnd('/') + "/children?X-Plex-Container-Start=0&X-Plex-Container-Size=" + Math.Clamp(limit, 1, 200)), token, timeout.Token);
        var entries = data.Elements("Video").Concat(data.Elements("Directory")).Take(Math.Clamp(limit, 1, 200)).Select(item =>
        {
            var itemKey = (string?)item.Attribute("key") ?? "";
            if (!Regex.IsMatch(itemKey, @"^/library/metadata/\d+(?:/children)?$", RegexOptions.CultureInvariant)) return null;
            return new CatalogEntry(new Uri(server, itemKey).AbsoluteUri, (string?)item.Attribute("title") ?? "Mục Plex", null, null,
                item.Name == "Directory" ? "Thư mục/mùa phim — mở tiếp để chọn tập" : "Plex Media Server");
        }).OfType<CatalogEntry>().ToArray();
        if (entries.Length == 0) throw new DownloadException("Không có phim/tập trong mục Plex này hoặc tài khoản không có quyền truy cập.");
        return entries;
    }

    public async Task<(string Path, RemoteMediaInfo Info)> DownloadAsync(DownloadRequest request, string work, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        if (request.SectionStart < TimeSpan.Zero || request.SectionEnd is { } sectionEnd && sectionEnd <= (request.SectionStart ?? TimeSpan.Zero))
            throw new DownloadException("Khoảng cắt video không hợp lệ.");
        var source = await ResolveAsync(request.Url, ct);
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromHours(6));
        using var client = CreateClient();
        using var message = Request(new Uri(source.MediaUrl), source.Headers["X-Plex-Token"]);
        using var response = await client.SendAsync(message, HttpCompletionOption.ResponseHeadersRead, timeout.Token);
        Check(response);
        if (response.Content.Headers.ContentType?.MediaType is "text/html" or "application/json" or "application/xml" or "text/xml")
            throw new DownloadException("Plex trả trang thông báo thay vì file video.");
        var file = Path.Combine(work, "Plex_" + source.Info.Id + source.Info.Extra["extension"]);
        await using (var input = await response.Content.ReadAsStreamAsync(timeout.Token))
        await using (var output = new FileStream(file, FileMode.CreateNew, FileAccess.Write, FileShare.None, 131072, true))
        {
            var buffer = new byte[131072]; long size = 0; int read;
            var total = response.Content.Headers.ContentLength;
            while ((read = await input.ReadAsync(buffer, timeout.Token)) > 0)
            {
                await output.WriteAsync(buffer.AsMemory(0, read), timeout.Token);
                size += read;
                progress?.Report(new ProgressInfo(total is > 0 ? Math.Min(0.85, 0.85 * size / total.Value) : -1, "Đang tải file gốc từ Plex"));
            }
            if (size == 0 || total is > 0 && size != total) throw new DownloadException("File Plex rỗng hoặc chưa tải đủ.");
        }
        if (request.Format == DownloadFormat.Best && request.SectionStart is null && request.SectionEnd is null) return (file, source.Info);
        using var lease = await resources.AcquireMediaAsync(timeout.Token);
        var args = new List<string> { "-nostdin", "-hide_banner", "-loglevel", "error", "-threads", resources.CurrentMediaThreads().ToString(CultureInfo.InvariantCulture) };
        if (request.SectionStart is { } start) args.AddRange(["-ss", start.TotalSeconds.ToString(CultureInfo.InvariantCulture)]);
        args.AddRange(["-i", file]);
        if (request.SectionEnd is { } end)
        {
            var length = end - (request.SectionStart ?? TimeSpan.Zero);
            if (length <= TimeSpan.Zero) throw new DownloadException("Khoảng cắt video không hợp lệ.");
            args.AddRange(["-t", length.TotalSeconds.ToString(CultureInfo.InvariantCulture)]);
        }
        var resultFile = Path.Combine(work, "Plex_" + source.Info.Id + (request.Format == DownloadFormat.AudioBest ? ".mp3" : "_converted.mp4"));
        if (request.Format == DownloadFormat.AudioBest) args.AddRange(["-vn", "-c:a", "libmp3lame", "-b:a", "320k"]);
        else
        {
            var height = request.Format switch { DownloadFormat.P480 => 480, DownloadFormat.P720 => 720, DownloadFormat.P1080 => 1080, DownloadFormat.Best4K => 2160, _ => 0 };
            if (height > 0) args.AddRange(["-vf", $"scale=-2:'min({height},ih)'", "-c:v", "libx264", "-preset", "veryfast", "-crf", "21"]);
            else args.AddRange(["-c:v", "copy"]);
            args.AddRange(request.Format == DownloadFormat.VideoMuted ? ["-an"] : ["-c:a", "aac", "-b:a", "192k"]);
        }
        args.Add(resultFile);
        var result = await runner.RunAsync(new ProcessSpec(tools.Resolve(ToolKind.Ffmpeg), args, Heavy: true), null, timeout.Token);
        if (result.ExitCode != 0 || !File.Exists(resultFile)) throw new DownloadException("Chuyển định dạng file Plex thất bại. Thử tải định dạng gốc.");
        return (resultFile, source.Info);
    }
}
