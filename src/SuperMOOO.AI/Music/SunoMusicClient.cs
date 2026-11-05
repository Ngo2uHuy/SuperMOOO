using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using SuperMOOO.AI.Http;

namespace SuperMOOO.AI.Music;

public sealed record SunoTool(string Name, string Title, string Description, JsonObject InputSchema, bool ReadOnly);

[Service]
public sealed class SunoMusicClient(IHttpClientProvider http, ISecretStore secrets, AppPaths paths, IMediaProbe probe)
{
    private const string Resource = "https://api.suno.com/mcp";
    private const string Issuer = "https://studio-api-prod.suno.com/api/v2/external/oauth";
    private static readonly SecretKey TokenKey = new("music:suno", "oauth");
    private readonly SemaphoreSlim _gate = new(1, 1);
    private string? _session;
    private string _protocol = "2025-03-26";
    private bool _initialized;
    private IReadOnlyList<SunoTool> _tools = [];
    private long _id;

    public async Task<bool> IsConnectedAsync(CancellationToken ct = default) => await LoadTokenAsync(ct) is { AccessToken.Length: > 0 };

    public async Task ConnectAsync(CancellationToken ct)
    {
        await _gate.WaitAsync(ct);
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromMinutes(5));
        try
        {
            var c = timeout.Token;
            var metadata = await MetadataAsync(c);
            var socket = new TcpListener(IPAddress.Loopback, 0);
            socket.Start(); var port = ((IPEndPoint)socket.LocalEndpoint).Port; socket.Stop();
            var redirect = $"http://127.0.0.1:{port}/callback/";
            using var listener = new HttpListener();
            listener.Prefixes.Add(redirect); listener.Start();
            var register = new JsonObject
            {
                ["client_name"] = "SuperMOOO", ["redirect_uris"] = new JsonArray(redirect),
                ["grant_types"] = new JsonArray("authorization_code", "refresh_token"),
                ["response_types"] = new JsonArray("code"), ["token_endpoint_auth_method"] = "none"
            };
            using var registration = AiHttp.Json(HttpMethod.Post, Endpoint(metadata, "registration_endpoint"), register);
            var client = await JsonAsync(registration, c);
            var clientId = client["client_id"]?.GetValue<string>() ?? throw new InvalidOperationException("Suno không cấp client_id. Tài khoản có thể chưa được mở MCP beta.");
            var state = Base64Url(RandomNumberGenerator.GetBytes(32));
            var verifier = Base64Url(RandomNumberGenerator.GetBytes(48));
            var challenge = Base64Url(SHA256.HashData(Encoding.ASCII.GetBytes(verifier)));
            var query = new Dictionary<string, string>
            {
                ["response_type"] = "code", ["client_id"] = clientId, ["redirect_uri"] = redirect,
                ["scope"] = "api:v0 credits:spend download library:read library:search library:write offline_access profile:read",
                ["state"] = state, ["code_challenge"] = challenge, ["code_challenge_method"] = "S256", ["resource"] = Resource
            };
            var authorization = Endpoint(metadata, "authorization_endpoint") + "?" + string.Join("&", query.Select(x => Uri.EscapeDataString(x.Key) + "=" + Uri.EscapeDataString(x.Value)));
            Process.Start(new ProcessStartInfo(authorization) { UseShellExecute = true });
            string? code = null;
            while (code is null)
            {
                var callback = await listener.GetContextAsync().WaitAsync(c);
                var valid = callback.Request.HttpMethod == "GET" && callback.Request.QueryString["state"] == state;
                var error = callback.Request.QueryString["error"];
                code = valid ? callback.Request.QueryString["code"] : null;
                callback.Response.StatusCode = valid ? 200 : 400;
                callback.Response.ContentType = "text/plain; charset=utf-8";
                var message = valid && code is not null ? "Đã nhận phản hồi Suno. Quay lại SuperMOOO để hoàn tất kết nối." : "Kết nối chưa được chấp thuận hoặc phản hồi không hợp lệ.";
                await callback.Response.OutputStream.WriteAsync(Encoding.UTF8.GetBytes(message), c);
                callback.Response.Close();
                if (valid && !string.IsNullOrEmpty(error)) throw new InvalidOperationException("Kết nối Suno chưa được chấp thuận. Kiểm tra quyền truy cập MCP beta của tài khoản.");
            }
            using var exchange = new HttpRequestMessage(HttpMethod.Post, Endpoint(metadata, "token_endpoint"))
            {
                Content = new FormUrlEncodedContent(new Dictionary<string, string>
                {
                    ["grant_type"] = "authorization_code", ["client_id"] = clientId, ["code"] = code,
                    ["redirect_uri"] = redirect, ["code_verifier"] = verifier, ["resource"] = Resource
                })
            };
            var tokens = await JsonAsync(exchange, c);
            await SaveTokenAsync(ParseToken(tokens, clientId, null), CancellationToken.None);
            _initialized = false; _session = null; _tools = [];
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        { throw new InvalidOperationException("Hết thời gian đăng nhập Suno (5 phút)."); }
        catch (Exception e) when (e is HttpListenerException or System.ComponentModel.Win32Exception)
        { throw new InvalidOperationException("Không mở được trình duyệt hoặc cổng nhận đăng nhập Suno. Kiểm tra quyền ứng dụng rồi kết nối lại.", e); }
        finally { _gate.Release(); }
    }

    public async Task DisconnectAsync(CancellationToken ct)
    {
        await _gate.WaitAsync(ct);
        try
        {
            var token = await LoadTokenAsync(ct);
            if (token is not null)
            {
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct); timeout.CancelAfter(TimeSpan.FromSeconds(30));
                var metadata = await MetadataAsync(timeout.Token);
                using var revoke = new HttpRequestMessage(HttpMethod.Post, Endpoint(metadata, "revocation_endpoint"))
                { Content = new FormUrlEncodedContent(new Dictionary<string, string> { ["token"] = token.RefreshToken ?? token.AccessToken, ["client_id"] = token.ClientId }) };
                using var response = await SendAsync(revoke, timeout.Token);
            }
            await secrets.DeleteAsync(TokenKey, ct);
            _initialized = false; _session = null; _tools = [];
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        { throw new InvalidOperationException("Ngắt kết nối Suno quá thời gian. Thử lại để thu hồi phiên đăng nhập."); }
        finally { _gate.Release(); }
    }

    public async Task<IReadOnlyList<SunoTool>> ListToolsAsync(CancellationToken ct)
    {
        await _gate.WaitAsync(ct);
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct); timeout.CancelAfter(TimeSpan.FromMinutes(2));
        try
        {
            var key = await AccessTokenAsync(timeout.Token);
            await InitializeAsync(key, timeout.Token);
            var tools = new List<SunoTool>(); string? cursor = null;
            for (var page = 0; page < 20; page++)
            {
                var result = await RpcAsync("tools/list", cursor is null ? new JsonObject() : new JsonObject { ["cursor"] = cursor }, key, timeout.Token);
                foreach (var node in result?["tools"] as JsonArray ?? [])
                {
                    var name = node?["name"]?.GetValue<string>();
                    if (string.IsNullOrWhiteSpace(name)) continue;
                    tools.Add(new(name, node?["title"]?.GetValue<string>() ?? name, node?["description"]?.GetValue<string>() ?? "",
                        node?["inputSchema"]?.DeepClone() as JsonObject ?? new JsonObject(), node?["annotations"]?["readOnlyHint"]?.GetValue<bool>() == true));
                }
                cursor = result?["nextCursor"]?.GetValue<string>();
                if (string.IsNullOrEmpty(cursor)) { _tools = tools; return _tools; }
            }
            throw new InvalidOperationException("Suno trả quá nhiều trang công cụ.");
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        { throw new InvalidOperationException("Tải danh sách công cụ Suno quá thời gian. Kiểm tra kết nối rồi thử lại."); }
        finally { _gate.Release(); }
    }

    // Chỉ gọi từ thao tác rõ ràng của người dùng: tool có thể dùng credit hoặc sửa thư viện.
    public async Task<JsonNode> CallToolAsync(string name, JsonObject arguments, CancellationToken ct)
    {
        await _gate.WaitAsync(ct);
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct); timeout.CancelAfter(TimeSpan.FromMinutes(10));
        try
        {
            var tool = _tools.FirstOrDefault(x => x.Name == name)
                ?? throw new InvalidOperationException("Tải lại danh sách công cụ Suno trước khi thực hiện.");
            ValidateArguments(tool.InputSchema, arguments);
            var key = await AccessTokenAsync(timeout.Token);
            await InitializeAsync(key, timeout.Token);
            return await RpcAsync("tools/call", new JsonObject { ["name"] = name, ["arguments"] = arguments.DeepClone() }, key, timeout.Token)
                ?? throw new InvalidOperationException("Suno không trả kết quả công cụ.");
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        { throw new InvalidOperationException("Công cụ Suno quá thời gian; kiểm tra thư viện trước khi chạy lại để tránh dùng thêm credit."); }
        finally { _gate.Release(); }
    }

    public async Task<string> DownloadAudioAsync(string url, CancellationToken ct)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) || uri.Scheme != "https" || !string.IsNullOrEmpty(uri.UserInfo) ||
            !(uri.Host.EndsWith(".suno.ai", StringComparison.OrdinalIgnoreCase) || uri.Host.EndsWith(".suno.com", StringComparison.OrdinalIgnoreCase)))
            throw new InvalidOperationException("Chỉ tải URL audio HTTPS do Suno trả về. Có thể nhập file tải từ thư viện Suno.");
        var directory = paths.CacheDir("music-suno"); Directory.CreateDirectory(directory);
        var file = Path.Combine(directory, Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(url))).ToLowerInvariant() + ".mp3");
        if (File.Exists(file)) return file;
        if (new DirectoryInfo(directory).EnumerateFiles().Sum(x => x.Length) > 2L * 1024 * 1024 * 1024)
            throw new InvalidOperationException("Cache Suno đã đầy (2 GB). Dọn cache trước khi tải thêm.");
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct); timeout.CancelAfter(TimeSpan.FromMinutes(5));
        try
        {
            using var request = new HttpRequestMessage(HttpMethod.Get, uri);
            using var response = await SendAsync(request, timeout.Token);
            await using (var input = await response.Content.ReadAsStreamAsync(timeout.Token))
            await using (var output = new FileStream(file + ".partial", FileMode.Create, FileAccess.Write, FileShare.None, 65536, true))
            {
                var buffer = new byte[65536]; long size = 0; int read;
                while ((read = await input.ReadAsync(buffer, timeout.Token)) > 0)
                { size += read; if (size > 100L * 1024 * 1024) throw new InvalidOperationException("File Suno vượt giới hạn 100 MB."); await output.WriteAsync(buffer.AsMemory(0, read), timeout.Token); }
            }
            var media = await probe.ProbeAsync(file + ".partial", timeout.Token);
            if (media.Audio is null || media.Duration <= TimeSpan.Zero) throw new InvalidOperationException("Suno không trả file âm thanh có thể phát.");
            File.Move(file + ".partial", file, true); return file;
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        { throw new InvalidOperationException("Tải audio Suno quá thời gian. Có thể tải lại cùng URL mà không tạo thêm bài nhạc."); }
    }

    private async Task InitializeAsync(string key, CancellationToken ct)
    {
        if (_initialized) return;
        var result = await RpcAsync("initialize", new JsonObject
        {
            ["protocolVersion"] = _protocol, ["capabilities"] = new JsonObject(),
            ["clientInfo"] = new JsonObject { ["name"] = "SuperMOOO", ["version"] = "1.0" }
        }, key, ct);
        _protocol = result?["protocolVersion"]?.GetValue<string>() ?? _protocol;
        await RpcAsync("notifications/initialized", null, key, ct, notification: true);
        _initialized = true;
    }

    private async Task<JsonNode?> RpcAsync(string method, JsonObject? parameters, string key, CancellationToken ct, bool notification = false)
    {
        var body = new JsonObject { ["jsonrpc"] = "2.0", ["method"] = method };
        var id = Interlocked.Increment(ref _id);
        if (!notification) body["id"] = id;
        if (parameters is not null) body["params"] = parameters;
        using var request = AiHttp.Json(HttpMethod.Post, Resource, body, bearer: key);
        request.Headers.TryAddWithoutValidation("Accept", "application/json, text/event-stream");
        request.Headers.TryAddWithoutValidation("MCP-Protocol-Version", _protocol);
        if (_session is not null) request.Headers.TryAddWithoutValidation("Mcp-Session-Id", _session);
        using var response = await SendAsync(request, ct);
        if (response.Headers.TryGetValues("Mcp-Session-Id", out var sessions)) _session = sessions.FirstOrDefault();
        if (notification) return null;
        JsonNode? envelope;
        if (response.Content.Headers.ContentType?.MediaType == "text/event-stream")
        {
            using var reader = new StreamReader(await response.Content.ReadAsStreamAsync(ct));
            var data = new StringBuilder(); var total = 0; envelope = null;
            while (await reader.ReadLineAsync(ct) is { } line)
            {
                total += line.Length; if (total > 4 * 1024 * 1024) throw new InvalidOperationException("Phản hồi Suno quá lớn.");
                if (line.StartsWith("data:", StringComparison.Ordinal)) data.AppendLine(line[5..].TrimStart());
                if (line.Length != 0 || data.Length == 0) continue;
                var candidate = AiHttp.ParseJson("suno", data.ToString()); data.Clear();
                if (candidate?["id"]?.ToString() == id.ToString(System.Globalization.CultureInfo.InvariantCulture)) { envelope = candidate; break; }
            }
        }
        else
        {
            await response.Content.LoadIntoBufferAsync(4 * 1024 * 1024, ct);
            envelope = AiHttp.ParseJson("suno", await response.Content.ReadAsStringAsync(ct));
        }
        if (envelope?["id"]?.ToString() != id.ToString(System.Globalization.CultureInfo.InvariantCulture))
            throw new InvalidOperationException("Suno trả phản hồi không khớp yêu cầu. Kiểm tra thư viện trước khi thực hiện lại công cụ.");
        if (envelope?["error"] is not null) throw new InvalidOperationException("Suno từ chối công cụ hoặc tham số. Tải lại danh sách công cụ và kiểm tra quyền MCP beta.");
        return envelope?["result"]?.DeepClone() ?? throw new InvalidOperationException("Suno không trả kết quả MCP hợp lệ.");
    }

    private async Task<string> AccessTokenAsync(CancellationToken ct)
    {
        var token = await LoadTokenAsync(ct) ?? throw new InvalidOperationException("Kết nối tài khoản Suno trước khi dùng công cụ.");
        if (token.ExpiresUtc > DateTimeOffset.UtcNow.AddMinutes(1)) return token.AccessToken;
        if (string.IsNullOrEmpty(token.RefreshToken)) throw new InvalidOperationException("Phiên Suno đã hết hạn. Kết nối lại tài khoản.");
        var metadata = await MetadataAsync(ct);
        using var refresh = new HttpRequestMessage(HttpMethod.Post, Endpoint(metadata, "token_endpoint"))
        { Content = new FormUrlEncodedContent(new Dictionary<string, string> { ["grant_type"] = "refresh_token", ["client_id"] = token.ClientId, ["refresh_token"] = token.RefreshToken, ["resource"] = Resource }) };
        token = ParseToken(await JsonAsync(refresh, ct), token.ClientId, token.RefreshToken);
        await SaveTokenAsync(token, CancellationToken.None); return token.AccessToken;
    }

    private async Task<JsonNode> MetadataAsync(CancellationToken ct)
    {
        using var request = new HttpRequestMessage(HttpMethod.Get, "https://studio-api-prod.suno.com/.well-known/oauth-authorization-server/api/v2/external/oauth");
        var result = await JsonAsync(request, ct);
        if (result["issuer"]?.GetValue<string>() != Issuer) throw new InvalidOperationException("Suno trả metadata OAuth không đúng issuer chính thức.");
        return result;
    }
    private static string Endpoint(JsonNode metadata, string key)
    {
        var value = metadata[key]?.GetValue<string>();
        if (!Uri.TryCreate(value, UriKind.Absolute, out var uri) || uri.Scheme != "https" || uri.Host != "studio-api-prod.suno.com" || !uri.AbsolutePath.StartsWith("/api/v2/external/oauth/", StringComparison.Ordinal))
            throw new InvalidOperationException("Endpoint OAuth Suno không hợp lệ.");
        return uri.AbsoluteUri;
    }
    private async Task<JsonNode> JsonAsync(HttpRequestMessage request, CancellationToken ct)
    {
        using var response = await SendAsync(request, ct);
        await response.Content.LoadIntoBufferAsync(1024 * 1024, ct);
        return AiHttp.ParseJson("suno", await response.Content.ReadAsStringAsync(ct));
    }
    private async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
    {
        HttpResponseMessage response;
        try { response = await http.Get("music-suno").SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct); }
        catch (HttpRequestException) { throw new InvalidOperationException("Không kết nối được Suno. Không tự chạy lại công cụ có thể dùng credit."); }
        if (response.IsSuccessStatusCode) return response;
        var status = (int)response.StatusCode; response.Dispose();
        if (status is 401 or 404) { _initialized = false; _session = null; }
        throw new InvalidOperationException($"Suno trả HTTP {status}. Kiểm tra đăng nhập, quyền MCP beta hoặc credit. Chưa tự thực hiện lại tác vụ.");
    }
    private static void ValidateArguments(JsonObject schema, JsonObject arguments)
    {
        foreach (var required in schema["required"] as JsonArray ?? [])
            if (required?.GetValue<string>() is { } name && arguments[name] is null) throw new InvalidOperationException($"Thiếu tham số Suno: {name}.");
        if (schema["additionalProperties"] is JsonValue extra && extra.TryGetValue<bool>(out var allowed) && !allowed && schema["properties"] is JsonObject properties)
            foreach (var argument in arguments)
                if (!properties.ContainsKey(argument.Key)) throw new InvalidOperationException($"Tham số Suno không tồn tại: {argument.Key}.");
    }
    private async Task<SunoToken?> LoadTokenAsync(CancellationToken ct)
    {
        try { return await secrets.GetAsync(TokenKey, ct) is { Length: > 0 } value ? JsonSerializer.Deserialize<SunoToken>(value) : null; }
        catch (JsonException e) { throw new InvalidDataException("Phiên đăng nhập Suno đã lưu không hợp lệ. Kết nối lại tài khoản.", e); }
    }
    private Task SaveTokenAsync(SunoToken token, CancellationToken ct) => secrets.SetAsync(TokenKey, JsonSerializer.Serialize(token), ct: ct);
    private static SunoToken ParseToken(JsonNode node, string clientId, string? previousRefresh) => new()
    {
        ClientId = clientId, AccessToken = node["access_token"]?.GetValue<string>() ?? throw new InvalidOperationException("Suno chưa cấp access token."),
        RefreshToken = node["refresh_token"]?.GetValue<string>() ?? previousRefresh,
        ExpiresUtc = DateTimeOffset.UtcNow.AddSeconds(node["expires_in"]?.GetValue<int>() ?? 3600)
    };
    private static string Base64Url(byte[] value) => Convert.ToBase64String(value).TrimEnd('=').Replace('+', '-').Replace('/', '_');
    private sealed class SunoToken
    {
        public string ClientId { get; set; } = "";
        public string AccessToken { get; set; } = "";
        public string? RefreshToken { get; set; }
        public DateTimeOffset ExpiresUtc { get; set; }
    }
}
