using System.Collections.Concurrent;
using System.ComponentModel;
using System.Diagnostics;
using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.Playwright;
using Microsoft.Win32;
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
    ISecretStore secrets, INetworkRouter router, NetworkRouteBroker broker, IRuntimeResources resources, AppPaths paths)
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
            await using var browser = await LaunchChromiumAsync(playwright, new()
            {
                Headless = false, ChromiumSandbox = true, Proxy = proxy,
                Args = proxy is null ? ["--disable-background-mode", "--no-proxy-server"] : ["--disable-background-mode"], Timeout = 30000
            });
            using var watchStop = CancellationTokenSource.CreateLinkedTokenSource(ct);
            var routeDefinition = broker.ListRoutes().FirstOrDefault(r => r.Id == route.RouteRef);
            var probe = routeDefinition is null ? null : broker.StatusProbe(routeDefinition);
            await using var watch = new BrowserRouteWatch(browser, probe, watchStop);
            using var tracking = await TrackAsync(browser, resources);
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
            else if (!await confirm("Đăng nhập và hoàn tất xác minh trong cửa sổ trình duyệt. Chọn đúng tài khoản/kênh rồi bấm Đã đăng nhập.").WaitAsync(ct))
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
                if (!await confirm("Trong cửa sổ trình duyệt, tự chọn video và tạo bản nháp. Không bấm Đăng công khai. Khi bản nháp đã lưu, bấm Hoàn tất ghi nhận. Dữ liệu request/response được mã hoá trên máy, không gửi cho bên thứ ba.").WaitAsync(ct))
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
            throw new InvalidOperationException("Không hoàn tất thao tác trong cửa sổ trình duyệt. Hoàn tất xác minh và thử kết nối lại.");
        }
        finally { _browserGate.Release(); }
    }

    /// <summary>
    /// Mở một cửa sổ trình duyệt riêng của app (hồ sơ lưu dưới DataRoot nên nhớ đăng nhập), để người dùng tự đăng nhập các nền tảng.
    /// Khi người dùng bấm xong, đọc toàn bộ cookie còn hạn và trả về để lớp trên lưu cho từng nền tảng.
    /// Không mã hoá App-Bound như Chrome hệ thống nên đọc được ổn định; cũng lưu sẵn phiên web cho YouTube/Facebook/TikTok nếu đủ cookie.
    /// </summary>
    /// <param name="browser"><see cref="AppBrowser"/>, "chrome" hoặc "msedge".</param>
    /// <param name="profile">Tên hồ sơ của app, hoặc thư mục hồ sơ Chrome/Edge (vd. "Profile 1").</param>
    public async Task<IReadOnlyList<ProfileCookie>> LoginSessionAsync(string browser, string profile, IReadOnlyList<string> startPages,
        Func<string, Task<bool>> confirm, CancellationToken ct)
    {
        var profileName = profile.Trim();
        if (profileName.Length == 0) profileName = DefaultLoginProfile;
        if (profileName.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0 || profileName is "." or "..")
            throw new InvalidOperationException("Tên hồ sơ không được chứa ký tự \\ / : * ? \" < > |.");
        if (!await _browserGate.WaitAsync(0, ct))
            throw new InvalidOperationException("Đang có một cửa sổ đăng nhập/ghi nhận. Hoàn tất hoặc huỷ cửa sổ đó trước.");
        try
        {
            using var playwright = await Playwright.CreateAsync();
            const string ConfirmText = "Đăng nhập các trang bạn cần trong cửa sổ vừa mở (mỗi nền tảng một tab, bỏ qua trang không dùng). Xong thì bấm Đã xong.";
            List<BrowserCookie> all;
            if (browser == AppBrowser)
            {
                var profileDir = LoginProfileDir(profileName);
                Directory.CreateDirectory(profileDir);
                await using var context = await LaunchLoginContextAsync(playwright, profileDir);
                context.SetDefaultTimeout(30000);
                // Tab đang mở sẵn (hồ sơ khôi phục phiên trước): host nào đã có tab thì không mở lại.
                var openHosts = context.Pages.Select(p => UrlHost(p.Url)).Where(h => h.Length > 0).ToList();
                var toOpen = startPages.Where(s => !openHosts.Any(h => SameSite(h, UrlHost(s)))).ToList();
                // Tab trống sẵn có dùng lại cho các trang cần mở để khỏi thừa tab; gán tuần tự rồi mới tải song song.
                var blanks = new Queue<IPage>(context.Pages.Where(p => UrlHost(p.Url).Length == 0));
                var jobs = new List<(IPage Page, string Url)>();
                foreach (var url in toOpen)
                    jobs.Add((blanks.Count > 0 ? blanks.Dequeue() : await context.NewPageAsync(), url));
                // Tải song song; trang chậm/lỗi mạng không chặn việc đăng nhập các trang khác.
                await Task.WhenAll(jobs.Select(async j =>
                {
                    try { await j.Page.GotoAsync(j.Url, new() { WaitUntil = WaitUntilState.Commit, Timeout = 20000 }); }
                    catch (PlaywrightException) { }
                }));
                if (!await confirm(ConfirmText).WaitAsync(ct))
                    throw new OperationCanceledException(ct);
                ct.ThrowIfCancellationRequested();
                all = (await context.CookiesAsync()).Where(Alive).ToList();
            }
            else
                all = await SystemBrowserLoginAsync(playwright, browser, profileName, startPages, () => confirm(ConfirmText), ct);
            foreach (var (platform, platformId, name) in WebSessionPlatforms)
            {
                var cookies = all.Where(c => AllowedHost(platform, c.Domain.TrimStart('.'))).ToList();
                var session = new StoredWebSession { Platform = platform, SavedUtc = DateTimeOffset.UtcNow, Cookies = cookies };
                if (!HasLoginCookies(session)) continue;
                var id = "platform-login-" + platformId;
                if (await connections.GetAsync(id, ct) is null)
                    await connections.UpsertAsync(new SocialConnection
                    {
                        Id = id, Platform = platform, DisplayName = "Cài đặt nền tảng — " + name,
                        CreatedUtc = DateTimeOffset.UtcNow, UpdatedUtc = DateTimeOffset.UtcNow
                    }, ct);
                await secrets.SetAsync(SessionKey(id), JsonSerializer.Serialize(session), ct: ct);
            }
            return all.Select(c => new ProfileCookie(c.Domain.TrimStart('.'), c.Name, c.Value, c.Path, c.Secure,
                c.Expires > 0 ? DateTimeOffset.FromUnixTimeSeconds((long)c.Expires) : null)).ToList();
        }
        catch (PlaywrightException ex)
        {
            var reason = ex.Message.Split('\n', 2)[0].Trim();
            throw new InvalidOperationException("Không mở được cửa sổ đăng nhập: " + reason);
        }
        finally { _browserGate.Release(); }
    }

    public const string DefaultLoginProfile = "Mặc định";
    public const string AppBrowser = "app";

    private static string SystemUserData(string browser) => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        browser == "msedge" ? @"Microsoft\Edge\User Data" : @"Google\Chrome\User Data");

    public static string SystemBrowserName(string browser) => browser == "msedge" ? "Microsoft Edge" : "Google Chrome";

    private static string UrlHost(string url) => Uri.TryCreate(url, UriKind.Absolute, out var u) ? u.Host.TrimStart('.') : "";

    private static bool SameSite(string a, string b) => a.Length > 0 && b.Length > 0
        && (a.Equals(b, StringComparison.OrdinalIgnoreCase) || a.EndsWith("." + b, StringComparison.OrdinalIgnoreCase) || b.EndsWith("." + a, StringComparison.OrdinalIgnoreCase));

    private static string? SystemBrowserExe(string browser)
    {
        var exe = browser == "msedge" ? "msedge.exe" : "chrome.exe";
        foreach (var hive in new[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            using var key = hive.OpenSubKey(@"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\" + exe);
            if (key?.GetValue(null) is string path && File.Exists(path.Trim('"'))) return path.Trim('"');
        }
        var sub = browser == "msedge" ? @"Microsoft\Edge\Application\msedge.exe" : @"Google\Chrome\Application\chrome.exe";
        return new[] { Environment.SpecialFolder.ProgramFiles, Environment.SpecialFolder.ProgramFilesX86, Environment.SpecialFolder.LocalApplicationData }
            .Select(f => Path.Combine(Environment.GetFolderPath(f), sub)).FirstOrDefault(File.Exists);
    }

    /// <summary>
    /// Mở Chrome/Edge thật trên bản chép hồ sơ như người dùng tự mở: đúng tài khoản Chrome, avatar, extension, cookie (cùng chrome.exe nên
    /// giải mã được). Lúc đăng nhập không có cổng gỡ lỗi hay cờ tự động hoá nào (Google chặn "trình duyệt không an toàn" khi thấy);
    /// bấm Đã xong thì đóng cửa sổ rồi mở lại chính trình duyệt đó ở chế độ ẩn trên cùng hồ sơ để đọc cookie.
    /// </summary>
    private async Task<List<BrowserCookie>> SystemBrowserLoginAsync(IPlaywright playwright, string browser, string profileDir,
        IReadOnlyList<string> startPages, Func<Task<bool>> confirm, CancellationToken ct)
    {
        var name = SystemBrowserName(browser);
        var exe = SystemBrowserExe(browser) ?? throw new InvalidOperationException($"Không tìm thấy {name} đã cài trên máy.");
        var userData = await Task.Run(() => CopySystemProfile(browser, profileDir), ct);
        // Hồ sơ khôi phục phiên trước: trang nào đã có trong phiên thì không mở thêm tab trùng.
        var restored = RestoredSessionText(Path.Combine(userData, profileDir));
        var toOpen = startPages.Where(s => UrlHost(s) is { Length: > 0 } h
            && !restored.Contains(h.StartsWith("www.", StringComparison.OrdinalIgnoreCase) ? h[4..] : h, StringComparison.OrdinalIgnoreCase)).ToList();
        using (var login = StartBrowser(exe, ["--user-data-dir=" + userData, "--profile-directory=" + profileDir,
            "--no-first-run", "--no-default-browser-check", "--start-maximized", .. toOpen]))
        {
            try
            {
                if (!await confirm().WaitAsync(ct))
                    throw new OperationCanceledException(ct);
                ct.ThrowIfCancellationRequested();
            }
            finally { await CloseBrowserAsync(login); }
        }
        var portFile = Path.Combine(userData, "DevToolsActivePort");
        File.Delete(portFile);
        // Cổng 0: trình duyệt tự chọn cổng trống rồi ghi vào DevToolsActivePort. Chrome 136+ chỉ mở cổng gỡ lỗi khi User Data không phải thư mục gốc.
        using var reader = StartBrowser(exe, ["--headless=new", "--user-data-dir=" + userData, "--profile-directory=" + profileDir,
            "--remote-debugging-port=0", "--no-first-run", "about:blank"]);
        IBrowser? cdp = null;
        try
        {
            cdp = await playwright.Chromium.ConnectOverCDPAsync("http://127.0.0.1:" + await DevToolsPortAsync(portFile, name, ct), new() { Timeout = 30000 });
            return (await cdp.Contexts[0].CookiesAsync()).Where(Alive).ToList();
        }
        finally
        {
            try { if (cdp is not null) await (await cdp.NewBrowserCDPSessionAsync()).SendAsync("Browser.close"); }
            catch (PlaywrightException) { }
            if (cdp is not null) await cdp.DisposeAsync();
            await CloseBrowserAsync(reader);
        }
    }

    private static Process StartBrowser(string exe, IEnumerable<string> args)
    {
        var start = new ProcessStartInfo(exe) { UseShellExecute = false };
        foreach (var arg in args) start.ArgumentList.Add(arg);
        return Process.Start(start) ?? throw new InvalidOperationException("Không mở được trình duyệt.");
    }

    /// <summary>Đóng êm (như bấm X) để trình duyệt ghi cookie xuống đĩa; quá lâu mới buộc tắt.</summary>
    private static async Task CloseBrowserAsync(Process process)
    {
        if (process.HasExited) return;
        try
        {
            // taskkill không /F gửi WM_CLOSE tới các cửa sổ của tiến trình.
            using var close = Process.Start(new ProcessStartInfo("taskkill", ["/PID", process.Id.ToString()]) { UseShellExecute = false, CreateNoWindow = true });
            await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(15));
        }
        catch (Exception ex) when (ex is TimeoutException or Win32Exception)
        {
            try { process.Kill(true); await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(5)); }
            catch (Exception e) when (e is InvalidOperationException or Win32Exception or TimeoutException) { }
        }
    }

    /// <summary>Nội dung phiên gần nhất nếu hồ sơ đặt "Tiếp tục từ nơi đã dừng" (trình duyệt sẽ mở lại các tab đó); không thì rỗng.</summary>
    private static string RestoredSessionText(string profilePath)
    {
        try
        {
            var restore = false;
            foreach (var file in new[] { "Secure Preferences", "Preferences" }.Select(f => Path.Combine(profilePath, f)).Where(File.Exists))
            {
                using var doc = JsonDocument.Parse(File.ReadAllText(file));
                if (doc.RootElement.TryGetProperty("session", out var s) && s.TryGetProperty("restore_on_startup", out var r) && r.TryGetInt32(out var v))
                    restore = v == 1;
            }
            if (!restore) return "";
            var last = new DirectoryInfo(Path.Combine(profilePath, "Sessions")).EnumerateFiles("Session_*").MaxBy(f => f.LastWriteTimeUtc);
            // URL trong file phiên lưu dạng UTF-8 nên dò host theo byte là đủ.
            return last is null ? "" : Encoding.Latin1.GetString(File.ReadAllBytes(last.FullName));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or JsonException) { return ""; }
    }

    private static async Task<int> DevToolsPortAsync(string portFile, string browserName, CancellationToken ct)
    {
        for (var i = 0; i < 150; i++)
        {
            try
            {
                if (File.Exists(portFile) && int.TryParse((await File.ReadAllLinesAsync(portFile, ct)).FirstOrDefault(), out var port) && port > 0)
                    return port;
            }
            catch (IOException) { } // trình duyệt đang ghi file
            await Task.Delay(200, ct);
        }
        // Cửa sổ của lượt trước còn mở thì lệnh mở mới chỉ chuyển sang cửa sổ đó, không ghi cổng.
        throw new InvalidOperationException($"{browserName} không phản hồi. Đóng cửa sổ {browserName} mà app mở lần trước rồi thử lại.");
    }

    /// <summary>Chrome/Edge có thư mục User Data trên máy.</summary>
    public static IReadOnlyList<string> SystemBrowsers() =>
        new[] { "chrome", "msedge" }.Where(b => File.Exists(Path.Combine(SystemUserData(b), "Local State"))).ToList();

    /// <summary>Hồ sơ của Chrome/Edge theo Local State: thư mục + tên hiển thị như màn "Who's using Chrome?".</summary>
    public static IReadOnlyList<(string Dir, string Label)> SystemProfiles(string browser)
    {
        try
        {
            using var doc = JsonDocument.Parse(File.ReadAllText(Path.Combine(SystemUserData(browser), "Local State")));
            if (!doc.RootElement.TryGetProperty("profile", out var p) || !p.TryGetProperty("info_cache", out var cache)
                || cache.ValueKind != JsonValueKind.Object) return [];
            static string Text(JsonElement e, string key) =>
                e.TryGetProperty(key, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString()!.Trim() : "";
            var list = new List<(string Dir, string Label)>();
            foreach (var item in cache.EnumerateObject()
                .Where(x => Directory.Exists(Path.Combine(SystemUserData(browser), x.Name)))
                .OrderBy(x => x.Name == "Default" ? 0 : 1).ThenBy(x => x.Name, StringComparer.OrdinalIgnoreCase))
            {
                var name = Text(item.Value, "name");
                var owner = Text(item.Value, "gaia_name") is { Length: > 0 } g ? g : Text(item.Value, "user_name");
                var label = name.Length == 0 ? item.Name : owner.Length > 0 && owner != name ? $"{name} ({owner})" : name;
                if (list.Any(x => x.Label == label)) label += $" [{item.Name}]";
                list.Add((item.Name, label));
            }
            return list;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or JsonException) { return []; }
    }

    /// <summary>
    /// Chrome 136+ không cho điều khiển trình duyệt trên thư mục User Data gốc, nên chép hồ sơ (trừ cache) sang thư mục của app
    /// rồi mở bằng chính Chrome/Edge đó. Hồ sơ gốc không bị đụng tới.
    /// </summary>
    private string CopySystemProfile(string browser, string profileDir)
    {
        var sourceRoot = SystemUserData(browser);
        var source = Path.Combine(sourceRoot, profileDir);
        if (!Directory.Exists(source))
            throw new InvalidOperationException($"Không thấy hồ sơ \"{profileDir}\" của {SystemBrowserName(browser)}.");
        var root = Path.Combine(paths.DataRoot, "browser", "system-profiles", browser, profileDir);
        // Giữ nguyên tên thư mục hồ sơ thật (vd. "Profile 9") để mở thẳng bằng --profile-directory, hiện đúng tên/avatar/extension.
        var target = Path.Combine(root, profileDir);
        try
        {
            // Cookies bị khoá khi trình duyệt đang mở: báo sớm, trước khi đụng tới bản chép cũ.
            using (File.Open(Path.Combine(source, "Network", "Cookies"), FileMode.Open, FileAccess.Read, FileShare.ReadWrite)) { }
            // Luôn chép mới: bản chép cũ có thể đã bị trình duyệt khác ghi đè (khoá/chữ ký cài đặt khác) làm mất extension và tài khoản.
            if (Directory.Exists(root)) Directory.Delete(root, true);
            // Chép cả hồ sơ (đăng nhập, extension, cài đặt), chỉ bỏ cache cho nhẹ.
            CopyTree(source, target);
            // Giữ nguyên Local State (gồm tên hồ sơ + khoá giải mã cookie) để mở thẳng, không hiện màn chọn hồ sơ.
            File.Copy(Path.Combine(sourceRoot, "Local State"), Path.Combine(root, "Local State"), true);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            var name = SystemBrowserName(browser);
            throw new InvalidOperationException($"{name} đang mở nên chưa chép được hồ sơ. Đóng hết cửa sổ {name} (kể cả chạy nền ở khay hệ thống, và cửa sổ app mở lần trước) rồi thử lại.");
        }
        return root;

        static void CopyTree(string from, string to)
        {
            // Cache tái tạo được, bỏ cho nhẹ và nhanh.
            string[] skipDirs = ["Cache", "Code Cache", "GPUCache", "GrShaderCache", "ShaderCache", "DawnCache",
                "DawnGraphiteCache", "DawnWebGPUCache", "GraphiteDawnCache", "Service Worker", "Crashpad", "component_crx_cache"];
            Directory.CreateDirectory(to);
            foreach (var file in Directory.EnumerateFiles(from))
            {
                var name = Path.GetFileName(file);
                // LOCK của leveldb luôn bị khoá khi trình duyệt mở và không cần cho bản chép.
                if (name == "LOCK" || name.EndsWith(".tmp", StringComparison.OrdinalIgnoreCase)) continue;
                try { File.Copy(file, Path.Combine(to, name), true); }
                catch (IOException) when (name is not "Cookies") { } // file đang ghi nhưng không thiết yếu thì bỏ qua
            }
            foreach (var dir in Directory.EnumerateDirectories(from))
            {
                var name = Path.GetFileName(dir);
                if (!skipDirs.Contains(name, StringComparer.OrdinalIgnoreCase)) CopyTree(dir, Path.Combine(to, name));
            }
        }
    }

    // Hồ sơ mặc định giữ thư mục cũ để không mất đăng nhập đã có; hồ sơ khác nằm riêng dưới login-profiles.
    private string LoginProfileDir(string name) => name == DefaultLoginProfile
        ? Path.Combine(paths.DataRoot, "browser", "login-session")
        : Path.Combine(paths.DataRoot, "browser", "login-profiles", name);

    /// <summary>Các hồ sơ đăng nhập đã tạo; mỗi hồ sơ nhớ một bộ tài khoản riêng.</summary>
    public IReadOnlyList<string> LoginProfiles()
    {
        var dir = Path.Combine(paths.DataRoot, "browser", "login-profiles");
        var names = Directory.Exists(dir)
            ? Directory.GetDirectories(dir).Select(Path.GetFileName).OfType<string>().Order(StringComparer.CurrentCultureIgnoreCase).ToList()
            : [];
        return [DefaultLoginProfile, .. names];
    }

    private static async Task<IBrowserContext> LaunchLoginContextAsync(IPlaywright playwright, string profileDir)
    {
        BrowserTypeLaunchPersistentContextOptions Options() => new()
        {
            Headless = false, AcceptDownloads = false, Timeout = 30000,
            ViewportSize = ViewportSize.NoViewport,
            IgnoreDefaultArgs = ["--enable-automation"],
            Args = ["--no-first-run", "--no-default-browser-check", "--restore-last-session=false", "--start-maximized"]
        };
        // Edge có sẵn trên Windows nên không phải tải Chromium (~150 MB). Hồ sơ do Chromium tạo từ trước vẫn mở bằng Chromium:
        // đổi trình duyệt trên cùng hồ sơ có thể bị từ chối vì lệch phiên bản và mất phiên đã đăng nhập.
        var marker = Path.Combine(profileDir, ".edge");
        if (File.Exists(marker) || !Directory.Exists(profileDir) || !Directory.EnumerateFileSystemEntries(profileDir).Any())
        {
            try
            {
                var options = Options();
                options.Channel = EdgeChannel;
                var context = await playwright.Chromium.LaunchPersistentContextAsync(profileDir, options);
                if (!File.Exists(marker)) await File.WriteAllTextAsync(marker, "");
                return context;
            }
            catch (PlaywrightException ex) when (EdgeMissing(ex)) { }
        }
        try { return await playwright.Chromium.LaunchPersistentContextAsync(profileDir, Options()); }
        // Máy chưa có Chromium đúng bản driver: tải một lần (vào ms-playwright) rồi mở lại.
        catch (PlaywrightException ex) when (ex.Message.Contains("Executable doesn't exist", StringComparison.Ordinal))
        {
            if (await Task.Run(() => Microsoft.Playwright.Program.Main(["install", "chromium"])) != 0)
                throw new InvalidOperationException("Không tải được Chromium cho cửa sổ đăng nhập. Kiểm tra mạng rồi thử lại.");
            return await playwright.Chromium.LaunchPersistentContextAsync(profileDir, Options());
        }
    }

    private static readonly (SocialPlatform Platform, string Id, string Name)[] WebSessionPlatforms =
        [(SocialPlatform.YouTube, "youtube", "YouTube"), (SocialPlatform.Facebook, "facebook", "Facebook"), (SocialPlatform.TikTok, "tiktok", "TikTok")];

    private const string EdgeChannel = "msedge";

    // Máy không có Edge (đã gỡ / Windows bản N): Playwright báo "distribution 'msedge' is not found" → dùng Chromium kèm app.
    private static bool EdgeMissing(PlaywrightException ex) => ex.Message.Contains("is not found", StringComparison.Ordinal);

    internal static async Task<IBrowser> LaunchChromiumAsync(IPlaywright playwright, BrowserTypeLaunchOptions options, string purpose = "cửa sổ đăng nhập")
    {
        try
        {
            options.Channel = EdgeChannel;
            return await playwright.Chromium.LaunchAsync(options);
        }
        catch (PlaywrightException ex) when (EdgeMissing(ex)) { options.Channel = null; }
        try { return await playwright.Chromium.LaunchAsync(options); }
        // Máy chưa có Chromium đúng bản driver: tải một lần (vào ms-playwright) rồi mở lại.
        catch (PlaywrightException ex) when (ex.Message.Contains("Executable doesn't exist", StringComparison.Ordinal))
        {
            if (await Task.Run(() => Microsoft.Playwright.Program.Main(["install", "chromium"])) != 0)
                throw new InvalidOperationException($"Không tải được Chromium cho {purpose}. Kiểm tra mạng rồi thử lại.");
            return await playwright.Chromium.LaunchAsync(options);
        }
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
            // Không thử lại mật khẩu tự động khi nền tảng từ chối; người dùng xử lý trong Chromium.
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
            401 or 403 => "Nền tảng từ chối phiên HTTP. Đăng nhập/xác minh lại trong Chromium; không tự thử lặp.",
            429 => "Nền tảng đang giới hạn tốc độ. Chờ trước khi kiểm tra lại.",
            >= 300 and < 400 => "Nền tảng yêu cầu chuyển hướng. Chưa kết luận phiên hợp lệ; cần adapter kiểm tra đích chuyển hướng.",
            >= 200 and < 300 => "Đã nhận phản hồi HTTP qua tuyến của tài khoản, không mở trình duyệt. Chưa xác nhận danh tính, quyền đăng hoặc upload thành công.",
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
        if (profile is null) throw new InvalidOperationException("Không ánh xạ được proxy đã cấp cho Chromium; không mở bằng IP trực tiếp.");
        if (profile.Scheme.StartsWith("socks", StringComparison.OrdinalIgnoreCase) && !string.IsNullOrEmpty(profile.Username))
            throw new InvalidOperationException("Chromium không hỗ trợ SOCKS có mật khẩu. Chọn proxy HTTP/HTTPS.");
        return new()
        {
            Server = $"{profile.Scheme}://{profile.Host}:{profile.Port}", Username = profile.Username,
            Password = string.IsNullOrEmpty(profile.Username) ? null : await secrets.GetAsync(ProxyProfileService.PasswordKey(profile.Id), ct)
        };
    }

    internal static async Task<IDisposable> TrackAsync(IBrowser browser, IRuntimeResources resources)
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
