using System.Collections.Concurrent;
using System.Diagnostics;
using System.Net;
using System.Text.Json;
using Microsoft.Playwright;
using SuperMOOO.Core.Publishing;
using BrowserCookie = Microsoft.Playwright.BrowserContextCookiesResult;

namespace SuperMOOO.Infrastructure.Network;

public sealed class StoredWebSession
{
    public SocialPlatform Platform { get; set; }
    public string UserAgent { get; set; } = "";
    public List<BrowserCookie> Cookies { get; set; } = [];
    public Dictionary<string, string> SessionFields { get; set; } = [];
    public DateTimeOffset SavedUtc { get; set; }
    public override string ToString() => $"Phiên web {Platform}, lưu lúc {SavedUtc:O}";
}

/// <summary>Trình duyệt chỉ sống trong lượt đăng nhập/ghi nhận; phiên HTTP lưu riêng từng tài khoản qua DPAPI.</summary>
[Service]
public sealed class WebAccountSessions(IConnectionRepository connections, IAccountRoute accountRoute, ISettingsStore settings,
    ISecretStore secrets, INetworkRouter router, NetworkRouteBroker broker, IRuntimeResources resources)
{
    private readonly SemaphoreSlim _browserGate = new(1, 1);
    public static SecretKey SessionKey(string id) => new("web-session:" + id, "cookies");
    private static SecretKey CaptureKey(string id) => new("web-session:" + id, "draft-capture");

    public async Task<bool> HasSessionAsync(string id, CancellationToken ct) =>
        (await secrets.ListAsync(SessionKey(id).Scope, ct)).Any(x => x.Key == SessionKey(id));

    public async Task ClearAsync(string id, CancellationToken ct)
    {
        if (!await _browserGate.WaitAsync(0, ct)) throw new InvalidOperationException("Hoàn tất hoặc huỷ lượt đăng nhập/ghi nhận trước khi ngắt phiên.");
        try
        {
            await secrets.DeleteAsync(SessionKey(id), ct);
            await secrets.DeleteAsync(CaptureKey(id), ct);
        }
        finally { _browserGate.Release(); }
    }

    public async Task<StoredWebSession> LoadAsync(string id, CancellationToken ct)
    {
        var raw = await secrets.GetAsync(SessionKey(id), ct);
        if (raw is null) throw new InvalidOperationException("Chưa có phiên web. Bấm Kết nối và đăng nhập trước.");
        try { return JsonSerializer.Deserialize<StoredWebSession>(raw) ?? throw new JsonException(); }
        catch (JsonException) { throw new InvalidOperationException("Phiên web đã lưu không đọc được. Đăng nhập lại."); }
    }

    public async Task<string> LoginAsync(string id, bool captureDraft, Func<string, Task<bool>> confirm, CancellationToken ct,
        string? username = null, string? password = null)
    {
        var connection = await connections.GetAsync(id, ct) ?? throw new InvalidOperationException("Tài khoản đã bị xoá.");
        if (!ConnectionModes.SupportsWebSession(connection.Platform))
            throw new InvalidOperationException("Phiên web hiện chỉ nhận YouTube, Facebook và TikTok.");
        if (!await _browserGate.WaitAsync(0, ct))
            throw new InvalidOperationException("Đang có một cửa sổ đăng nhập/ghi nhận. Hoàn tất hoặc huỷ cửa sổ đó trước.");
        try
        {
            using var route = await accountRoute.AcquireAsync(id, ct);
            using var routeHandler = route.Handler;
            var proxy = route.RouteKind == "proxy" ? await ProxyAsync(connection, route, ct) : null;
            using var playwright = await Playwright.CreateAsync();
            await using var browser = await playwright.Chromium.LaunchAsync(new()
            {
                Channel = "msedge", Headless = false, ChromiumSandbox = true, Proxy = proxy,
                Args = proxy is null ? ["--disable-background-mode", "--no-proxy-server"] : ["--disable-background-mode"], Timeout = 30000
            });
            using var watchStop = CancellationTokenSource.CreateLinkedTokenSource(ct);
            var routeDefinition = broker.ListRoutes().FirstOrDefault(r => r.Id == route.RouteRef);
            var probe = routeDefinition is null ? null : broker.StatusProbe(routeDefinition);
            await using var watch = new BrowserRouteWatch(browser, probe, watchStop);
            using var tracking = await TrackAsync(browser);
            await using var context = await browser.NewContextAsync(new() { AcceptDownloads = false });
            context.SetDefaultTimeout(30000);
            if (username is null && await HasSessionAsync(id, ct))
            {
                var saved = await LoadAsync(id, ct);
                if (saved.Platform != connection.Platform) throw new InvalidOperationException("Phiên đã lưu thuộc nền tảng khác; ngắt phiên rồi đăng nhập lại.");
                await context.AddCookiesAsync(saved.Cookies.Where(c => AllowedHost(connection.Platform, c.Domain.TrimStart('.')) && Alive(c))
                    .Select(c => new Microsoft.Playwright.Cookie
                    {
                        Name = c.Name, Value = c.Value, Domain = c.Domain, Path = c.Path,
                        Secure = c.Secure, HttpOnly = c.HttpOnly, SameSite = c.SameSite, Expires = c.Expires
                    }));
            }
            var page = await context.NewPageAsync();
            var loginUrl = username is null ? Home(connection.Platform) : connection.Platform switch
            {
                SocialPlatform.Facebook => "https://www.facebook.com/login/",
                SocialPlatform.TikTok => "https://www.tiktok.com/login/phone-or-email/email",
                _ => "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fstudio.youtube.com%2F"
            };
            await page.GotoAsync(loginUrl, new() { WaitUntil = WaitUntilState.DOMContentLoaded });
            if (username is not null)
                await LoginWithCredentialsAsync(context, page, connection.Platform, username, password!, ct);
            else if (!await confirm("Đăng nhập và hoàn tất xác minh trong Edge. Chọn đúng tài khoản/kênh rồi bấm Đã đăng nhập.").WaitAsync(ct))
                throw new OperationCanceledException(ct);
            ct.ThrowIfCancellationRequested();
            var session = await SnapshotAsync(context, page, connection.Platform);
            if (!HasLoginCookies(session))
                throw new InvalidOperationException("Chưa tìm thấy cookie phiên đăng nhập của nền tảng. Hoàn tất đăng nhập trước khi lưu.");
            if (Uri.TryCreate(page.Url, UriKind.Absolute, out var sessionUri) && AllowedHost(connection.Platform, sessionUri.Host))
                session.SessionFields = await page.EvaluateAsync<Dictionary<string, string>>("""
                    () => {
                        const fields = {};
                        for (const name of ['fb_dtsg', 'jazoest', 'lsd', 'csrf_token']) {
                            const value = document.querySelector('input[name="' + name + '"]')?.value;
                            if (value && value.length < 16384) fields[name] = value;
                        }
                        return fields;
                    }
                    """);
            if (route.Reverify is not null) await route.Reverify(ct);
            var current = await connections.GetAsync(id, ct);
            if (current?.Platform != connection.Platform) throw new InvalidOperationException("Tài khoản đã bị xoá hoặc đổi nền tảng trong lúc đăng nhập.");
            await secrets.SetAsync(SessionKey(id), JsonSerializer.Serialize(session), ct: ct);
            if (!captureDraft) return $"Đã lưu mã hoá {session.Cookies.Count} cookie và {session.SessionFields.Count} trường token phiên. Không tự cấp API key/OAuth. Chưa xác nhận quyền đăng.";

            var captures = new ConcurrentQueue<DraftExchange>();
            var tasks = new ConcurrentBag<Task>();
            var count = 0;
            void OnResponse(object? sender, IResponse response)
            {
                if (!CaptureUrl(connection.Platform, response.Url) || Interlocked.Increment(ref count) > 60) return;
                tasks.Add(CaptureAsync(response, captures));
            }
            context.Response += OnResponse;
            try
            {
                await page.GotoAsync(DraftPage(connection.Platform), new() { WaitUntil = WaitUntilState.DOMContentLoaded });
                if (!await confirm("Trong Edge, tự chọn video và tạo bản nháp. Không bấm Đăng công khai. Khi bản nháp đã lưu, bấm Hoàn tất ghi nhận. Dữ liệu request/response được mã hoá trên máy, không gửi cho bên thứ ba.").WaitAsync(ct))
                    throw new OperationCanceledException(ct);
            }
            finally { context.Response -= OnResponse; }
            await Task.WhenAll(tasks.ToArray()).WaitAsync(TimeSpan.FromSeconds(15), ct);
            if (route.Reverify is not null) await route.Reverify(ct);
            await secrets.SetAsync(SessionKey(id), JsonSerializer.Serialize(await SnapshotAsync(context, page, connection.Platform)), ct: ct);
            await secrets.SetAsync(CaptureKey(id), JsonSerializer.Serialize(captures.ToArray()), ct: ct);
            return $"Đã ghi nhận {captures.Count} phản hồi của luồng bản nháp và lưu mã hoá. Chưa bật tự động phát lại request đăng bài.";
        }
        catch (PlaywrightException)
        {
            // Exception của driver có thể chứa URL hoặc dữ liệu phiên.
            throw new InvalidOperationException("Không hoàn tất thao tác Edge. Kiểm tra Edge đã cài, hoàn tất xác minh và thử kết nối lại.");
        }
        finally { _browserGate.Release(); }
    }

    private static async Task LoginWithCredentialsAsync(IBrowserContext context, IPage page,
        SocialPlatform platform, string username, string password, CancellationToken ct)
    {
        var userFilled = false;
        var passwordFilled = false;
        while (true)
        {
            ct.ThrowIfCancellationRequested();
            if (page.IsClosed) throw new InvalidOperationException("Cửa sổ đăng nhập đã đóng.");
            var cookies = (await context.CookiesAsync()).Where(c => AllowedHost(platform, c.Domain.TrimStart('.')) && Alive(c)).ToList();
            if (HasLoginCookies(new StoredWebSession { Platform = platform, Cookies = cookies })) return;
            var trusted = Uri.TryCreate(page.Url, UriKind.Absolute, out var uri) && uri.Scheme == "https"
                && (platform == SocialPlatform.YouTube ? uri.Host == "accounts.google.com" : AllowedHost(platform, uri.Host));
            if (trusted)
            {
                var user = page.Locator(platform switch
                {
                    SocialPlatform.Facebook => "input[name='email']",
                    SocialPlatform.TikTok => "input[name='username']",
                    _ => "input[type='email']"
                }).First;
                if (!userFilled && await user.IsVisibleAsync())
                {
                    await user.FillAsync(username);
                    userFilled = true;
                    if (platform == SocialPlatform.YouTube) await user.PressAsync("Enter");
                }
                var pass = page.Locator("input[type='password']").First;
                if (userFilled && !passwordFilled && await pass.IsVisibleAsync())
                {
                    await pass.FillAsync(password);
                    passwordFilled = true;
                    await pass.PressAsync("Enter");
                }
            }
            // Không thử lại mật khẩu tự động khi nền tảng từ chối; người dùng xử lý trong Edge.
            await Task.Delay(1000, ct);
        }
    }

    public async Task<WebSessionHttp> OpenHttpAsync(string id, CancellationToken ct)
    {
        var connection = await connections.GetAsync(id, ct) ?? throw new InvalidOperationException("Tài khoản đã bị xoá.");
        var saved = await LoadAsync(id, ct);
        if (saved.Platform != connection.Platform || !HasLoginCookies(saved))
            throw new InvalidOperationException("Phiên web thiếu cookie đăng nhập còn hạn. Kết nối lại.");
        var route = await accountRoute.AcquireAsync(id, ct);
        try
        {
            HttpMessageHandler handler = route.Handler;
            while (handler is DelegatingHandler wrapper && wrapper.InnerHandler is not null) handler = wrapper.InnerHandler;
            if (handler is not SocketsHttpHandler sockets)
                throw new InvalidOperationException("Tuyến mạng chưa hỗ trợ HTTP phiên web.");
            // Chuyển hướng phải được caller kiểm tra host trước khi gửi tiếp, tránh lộ cookie sang host khác.
            sockets.AllowAutoRedirect = false;
            sockets.UseCookies = false;
            var cookies = new CookieContainer();
            foreach (var c in saved.Cookies.Where(c => Alive(c) && AllowedHost(saved.Platform, c.Domain.TrimStart('.'))))
            {
                cookies.Add(new System.Net.Cookie(c.Name, c.Value, c.Path, c.Domain)
                {
                    Secure = c.Secure, HttpOnly = c.HttpOnly,
                    Expires = c.Expires > 0 ? DateTimeOffset.FromUnixTimeSeconds((long)c.Expires).UtcDateTime : DateTime.MinValue
                });
            }
            return new WebSessionHttp(new HttpClient(route.Handler) { Timeout = TimeSpan.FromMinutes(2) }, route, saved, cookies);
        }
        catch { route.Handler.Dispose(); route.Dispose(); throw; }
    }

    public async Task<string> CheckHttpAsync(string id, CancellationToken ct)
    {
        var saved = await LoadAsync(id, ct);
        using var http = await OpenHttpAsync(id, ct);
        using var request = new HttpRequestMessage(HttpMethod.Get, Home(saved.Platform));
        using var response = await http.SendAsync(request, ct);
        return (int)response.StatusCode switch
        {
            401 or 403 => "Nền tảng từ chối phiên HTTP. Đăng nhập/xác minh lại trong Edge; không tự thử lặp.",
            429 => "Nền tảng đang giới hạn tốc độ. Chờ trước khi kiểm tra lại.",
            >= 300 and < 400 => "Nền tảng yêu cầu chuyển hướng. Chưa kết luận phiên hợp lệ; cần adapter kiểm tra đích chuyển hướng.",
            >= 200 and < 300 => "Đã nhận phản hồi HTTP qua tuyến của tài khoản, không mở Edge. Chưa xác nhận danh tính, quyền đăng hoặc upload thành công.",
            _ => $"Kiểm tra phiên trả HTTP {(int)response.StatusCode}. Chưa xác nhận phiên đăng nhập."
        };
    }

    private async Task<Microsoft.Playwright.Proxy> ProxyAsync(SocialConnection connection, AccountRouteLease lease, CancellationToken ct)
    {
        if (lease.RouteKind != "proxy") return new() { Server = "direct://" };
        var profiles = settings.Get<NetworkSettings>("network").Profiles;
        var route = broker.ListRoutes().FirstOrDefault(r => r.Id == lease.RouteRef);
        var profile = profiles.FirstOrDefault(p => p.Id == (route?.Ref ?? lease.RouteRef))
            ?? profiles.FirstOrDefault(p => $"{p.Scheme}://{p.Host}:{p.Port}".TrimEnd('/') == lease.RouteRef?.TrimEnd('/'));
        if (profile is null && connection.RouteProfileId is null && router.Current.ProxyUri == lease.RouteRef
            && Uri.TryCreate(lease.RouteRef, UriKind.Absolute, out var uri))
            profile = profiles.FirstOrDefault(p => p.Scheme == uri.Scheme && p.Host == uri.Host && p.Port == uri.Port);
        if (profile is null) throw new InvalidOperationException("Không ánh xạ được proxy đã cấp cho Edge; không mở bằng IP trực tiếp.");
        if (profile.Scheme.StartsWith("socks", StringComparison.OrdinalIgnoreCase) && !string.IsNullOrEmpty(profile.Username))
            throw new InvalidOperationException("Edge không hỗ trợ SOCKS có mật khẩu. Chọn proxy HTTP/HTTPS.");
        return new()
        {
            Server = $"{profile.Scheme}://{profile.Host}:{profile.Port}", Username = profile.Username,
            Password = string.IsNullOrEmpty(profile.Username) ? null : await secrets.GetAsync(ProxyProfileService.PasswordKey(profile.Id), ct)
        };
    }

    private async Task<IDisposable> TrackAsync(IBrowser browser)
    {
        var cdp = await browser.NewBrowserCDPSessionAsync();
        try
        {
            var info = await cdp.SendAsync("SystemInfo.getProcessInfo");
            var pid = info!.Value.GetProperty("processInfo").EnumerateArray().First(x => x.GetProperty("type").GetString() == "browser")
                .GetProperty("id").GetInt32();
            var process = Process.GetProcessById(pid);
            try { return new BrowserTracking(process, resources.TrackProcess(process)); }
            catch { process.Dispose(); throw; }
        }
        finally { await cdp.DetachAsync(); }
    }

    private static async Task<StoredWebSession> SnapshotAsync(IBrowserContext context, IPage page, SocialPlatform platform) => new()
    {
        Platform = platform, SavedUtc = DateTimeOffset.UtcNow,
        UserAgent = await page.EvaluateAsync<string>("() => navigator.userAgent"),
        Cookies = (await context.CookiesAsync()).Where(c => AllowedHost(platform, c.Domain.TrimStart('.')) && Alive(c)).ToList()
    };

    private sealed class BrowserTracking(Process process, IDisposable tracking) : IDisposable
    {
        public void Dispose()
        {
            tracking.Dispose();
            process.Dispose();
        }
    }

    private sealed class BrowserRouteWatch : IAsyncDisposable
    {
        private readonly CancellationTokenSource _stop;
        private readonly Task _watch;

        public BrowserRouteWatch(IBrowser browser, Func<CancellationToken, Task<bool>>? probe, CancellationTokenSource stop)
        {
            _stop = stop;
            _watch = probe is null ? Task.CompletedTask : WatchAsync(browser, probe, stop.Token);
        }

        private static async Task WatchAsync(IBrowser browser, Func<CancellationToken, Task<bool>> probe, CancellationToken ct)
        {
            using var timer = new PeriodicTimer(TimeSpan.FromSeconds(2));
            try
            {
                while (await timer.WaitForNextTickAsync(ct))
                {
                    bool up;
                    try { up = await probe(ct); }
                    catch (OperationCanceledException) when (ct.IsCancellationRequested) { return; }
                    catch (Exception ex) when (ex is IOException or InvalidOperationException or System.ComponentModel.Win32Exception) { up = false; }
                    if (up) continue;
                    await browser.CloseAsync();
                    return;
                }
            }
            catch (OperationCanceledException) when (ct.IsCancellationRequested) { }
            catch (PlaywrightException) { /* Trình duyệt đã được người dùng đóng. */ }
        }

        public async ValueTask DisposeAsync()
        {
            _stop.Cancel();
            await _watch;
        }
    }

    private static bool Alive(BrowserCookie c) => c.Expires <= 0 || c.Expires > DateTimeOffset.UtcNow.ToUnixTimeSeconds();
    private static bool HasLoginCookies(StoredWebSession s)
    {
        var names = s.Cookies.Where(c => Alive(c) && c.Value.Length > 0).Select(c => c.Name).ToHashSet(StringComparer.Ordinal);
        return s.Platform switch
        {
            SocialPlatform.Facebook => names.Contains("c_user") && names.Contains("xs"),
            SocialPlatform.TikTok => names.Contains("sessionid") || names.Contains("sessionid_ss"),
            SocialPlatform.YouTube => names.Contains("SAPISID") || names.Contains("__Secure-3PAPISID"),
            _ => false
        };
    }

    internal static bool AllowedHost(SocialPlatform platform, string host)
    {
        var domain = platform switch { SocialPlatform.YouTube => "youtube.com", SocialPlatform.Facebook => "facebook.com", SocialPlatform.TikTok => "tiktok.com", _ => "" };
        return domain.Length > 0 && (host.Equals(domain, StringComparison.OrdinalIgnoreCase) || host.EndsWith("." + domain, StringComparison.OrdinalIgnoreCase));
    }

    private static string Home(SocialPlatform p) => p switch
    {
        SocialPlatform.YouTube => "https://studio.youtube.com/", SocialPlatform.Facebook => "https://www.facebook.com/",
        SocialPlatform.TikTok => "https://www.tiktok.com/", _ => throw new InvalidOperationException("Nền tảng chưa hỗ trợ phiên web.")
    };
    private static string DraftPage(SocialPlatform p) => p == SocialPlatform.TikTok ? "https://www.tiktok.com/tiktokstudio/upload" : Home(p);

    private static bool CaptureUrl(SocialPlatform platform, string url) =>
        Uri.TryCreate(url, UriKind.Absolute, out var u) && u.Scheme == "https" && AllowedHost(platform, u.Host)
        && !u.AbsolutePath.Contains("passport", StringComparison.OrdinalIgnoreCase)
        && !u.AbsolutePath.Contains("login", StringComparison.OrdinalIgnoreCase)
        && (u.AbsolutePath.Contains("/youtubei/v1/upload/", StringComparison.Ordinal)
            || u.AbsolutePath.Contains("/youtubei/v1/video_manager/", StringComparison.Ordinal)
            || u.AbsolutePath == "/api/graphql/" || u.AbsolutePath.Contains("/ajax/video/", StringComparison.Ordinal)
            || u.AbsolutePath.Contains("/upload", StringComparison.Ordinal) || u.AbsolutePath.Contains("/project/", StringComparison.Ordinal));

    private sealed record DraftExchange(string Url, string Method, int Status, string? RequestBody, string? ResponseBody);

    private static async Task CaptureAsync(IResponse response, ConcurrentQueue<DraftExchange> captures)
    {
        const int limit = 65536;
        try
        {
            var request = response.Request;
            var type = request.Headers.GetValueOrDefault("content-type", "");
            var post = type.Contains("json", StringComparison.OrdinalIgnoreCase) || type.Contains("x-www-form-urlencoded", StringComparison.OrdinalIgnoreCase)
                ? request.PostData : null;
            if (new Uri(response.Url).AbsolutePath == "/api/graphql/"
                && (post is null || !(post.Contains("Video", StringComparison.Ordinal) || post.Contains("Composer", StringComparison.Ordinal)
                                     || post.Contains("Upload", StringComparison.Ordinal) || post.Contains("CreatePost", StringComparison.Ordinal)))) return;
            var headers = response.Headers;
            string? body = null;
            if (headers.GetValueOrDefault("content-type", "").Contains("json", StringComparison.OrdinalIgnoreCase)
                && int.TryParse(headers.GetValueOrDefault("content-length"), out var length) && length <= limit)
                body = await response.TextAsync();
            captures.Enqueue(new(response.Url, request.Method, response.Status, post?.Length <= limit ? post : null, body?.Length <= limit ? body : null));
        }
        catch (PlaywrightException) { captures.Enqueue(new(response.Url, response.Request.Method, response.Status, null, null)); }
    }
}

/// <summary>HTTP không mở trình duyệt; không chuyển hướng hay tự phát lại thao tác ghi.</summary>
public sealed class WebSessionHttp(HttpClient client, AccountRouteLease route, StoredWebSession session, CookieContainer cookies) : IDisposable
{
    public async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
    {
        var uri = request.RequestUri;
        if (uri is null || !uri.IsAbsoluteUri || uri.Scheme != "https" || !WebAccountSessions.AllowedHost(session.Platform, uri.Host))
            throw new InvalidOperationException("Địa chỉ HTTP không thuộc nền tảng của phiên đăng nhập.");
        request.Headers.Remove("Cookie");
        request.Headers.TryAddWithoutValidation("Cookie", cookies.GetCookieHeader(uri));
        request.Headers.Remove("User-Agent");
        request.Headers.TryAddWithoutValidation("User-Agent", session.UserAgent);
        if (route.Reverify is not null) await route.Reverify(ct);
        var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct);
        try
        {
            if (response.Headers.TryGetValues("Set-Cookie", out var values))
                foreach (var value in values) cookies.SetCookies(uri, value);
        }
        catch (CookieException)
        {
            response.Dispose();
            throw new InvalidOperationException("Nền tảng trả cookie không hợp lệ; cần làm mới phiên web.");
        }
        return response;
    }

    public void Dispose()
    {
        client.Dispose();
        route.Dispose();
    }
}
