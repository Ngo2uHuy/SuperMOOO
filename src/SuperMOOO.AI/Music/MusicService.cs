using System.Collections.Concurrent;
using System.Globalization;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using SuperMOOO.AI.Http;
using SuperMOOO.AI.Keys;

namespace SuperMOOO.AI.Music;

[Service]
public sealed class MusicService(IHttpClientProvider http, ApiKeyPool keys, ISecretStore secrets,
    ISettingsStore settings, AppPaths paths, IMediaProbe probe)
{
    private const long MaxAudioBytes = 100L * 1024 * 1024;
    private readonly ConcurrentDictionary<string, SemaphoreSlim> _gates = new();
    private readonly SemaphoreSlim _cacheGate = new(1, 1);
    public static IReadOnlyList<MusicProviderInfo> Providers { get; } =
    [
        new("elevenlabs", "Eleven Music", false, false, 3, 600, true),
        new("stability", "Stable Audio 3", true, false, 1, 380, true),
        new("ace-step", "ACE-Step 1.5 (máy cá nhân)", true, true, 10, 600, false)
    ];

    public async Task<ProviderCheckResult> CheckAsync(string provider, CancellationToken ct)
    {
        var info = Provider(provider);
        if (info.RequiresKey)
            return await keys.HasKeyAsync(provider, ct)
                ? new(true, null, "Đã có API key; chưa xác minh hạn mức hoặc quyền tạo nhạc.")
                : new(false, ProviderErrorKind.KeyMissing, "Nhập API key tại Cài đặt → API key.");
        try
        {
            using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeout.CancelAfter(TimeSpan.FromSeconds(10));
            using var request = new HttpRequestMessage(HttpMethod.Get, AceBase() + "/health");
            using var response = await SendAsync(request, provider, timeout.Token);
            return new(true, null, "ACE-Step đang phản hồi; tốc độ phụ thuộc model và phần cứng.");
        }
        catch (Exception e) when (e is HttpRequestException or ProviderException || e is OperationCanceledException && !ct.IsCancellationRequested)
        { return new(false, ProviderErrorKind.Network, "Không kết nối được ACE-Step. Khởi động API server riêng và kiểm tra URL."); }
    }

    public async Task<MusicResult> GenerateAsync(MusicRequest request, IProgress<string>? progress, CancellationToken ct)
    {
        var info = Provider(request.Provider);
        Validate(request, info);
        var config = settings.Get<MusicSettings>("ai.music");
        var model = request.Model?.Trim();
        if (string.IsNullOrEmpty(model)) model = request.Provider switch
        { "elevenlabs" => config.ElevenModel, "stability" => "stable-audio-3", _ => config.AceStepModel };
        if (request.Provider == "elevenlabs" && model is not ("music_v1" or "music_v2" or "music_v2_5"))
            throw new InvalidOperationException("Model Eleven Music phải là music_v1, music_v2 hoặc music_v2_5.");
        if (request.Provider == "stability" && model != "stable-audio-3")
            throw new InvalidOperationException("Stable Audio hiện hỗ trợ model stable-audio-3.");
        var gate = _gates.GetOrAdd(request.Provider, _ => new SemaphoreSlim(1, 1));
        await gate.WaitAsync(ct);
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(ct);
        deadline.CancelAfter(TimeSpan.FromMinutes(45));
        try
        {
            var c = deadline.Token;
            string? sourceHash = null;
            if (!string.IsNullOrWhiteSpace(request.ReferenceAudioPath))
            {
                var media = await probe.ProbeAsync(request.ReferenceAudioPath, c);
                if (media.Audio is null || media.Duration <= TimeSpan.Zero) throw new InvalidOperationException("File mẫu không có âm thanh hợp lệ.");
                if (request.Provider == "stability" && (media.Duration.TotalSeconds < 6 || media.Duration.TotalSeconds > 380))
                    throw new InvalidOperationException("Mẫu Stable Audio phải dài 6–380 giây.");
                await using var source = File.OpenRead(request.ReferenceAudioPath);
                sourceHash = Convert.ToHexString(await SHA256.HashDataAsync(source, c));
            }
            string RequestHash(bool thinking)
            {
                var fingerprint = JsonSerializer.Serialize(new { Request = request with { ReferenceAudioPath = null, Model = model }, sourceHash,
                    Endpoint = request.Provider == "ace-step" ? AceBase() : "official", AceStepThinking = thinking, Version = 1 });
                return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(fingerprint))).ToLowerInvariant();
            }
            var directory = paths.CacheDir("music");
            Directory.CreateDirectory(directory);
            var hash = RequestHash(request.Provider == "ace-step" && config.AceStepThinking);
            if (request.Provider != "ace-step" && !File.Exists(Path.Combine(directory, hash + ".json")))
            {
                // Giữ ledger cũ: đổi tùy chọn ACE-Step không được tạo thêm yêu cầu cloud tính phí.
                var previous = RequestHash(true);
                if (File.Exists(Path.Combine(directory, previous + ".json"))) hash = previous;
            }
            var stem = Path.Combine(directory, hash);
            var ledgerPath = stem + ".json";
            var ledger = File.Exists(ledgerPath) ? JsonSerializer.Deserialize<MusicLedger>(await File.ReadAllTextAsync(ledgerPath, c)) : null;
            if (ledger?.Submitted == true && File.Exists(stem + ".mp3"))
            {
                // File chỉ xuất hiện sau khi đã kiểm tra audio và đổi tên nguyên tử.
                if (!ledger.Completed)
                {
                    ledger.Completed = true;
                    await SaveLedgerAsync(ledgerPath, ledger, CancellationToken.None);
                }
                return new(stem + ".mp3", request.Provider, model!, ledger.RemoteId, true);
            }
            if (ledger?.Submitted == true && ledger.RemoteId is null)
                throw new InvalidOperationException("Yêu cầu trước đã gửi nhưng chưa nhận được mã tác vụ. Kiểm tra thư viện nhà cung cấp trước khi tạo phiên bản mới để tránh tính phí hai lần.");
            var key = info.RequiresKey ? await GetKeyAsync(request.Provider, c) : await OptionalKeyAsync(request.Provider, c);
            if (ledger is null)
            {
                await _cacheGate.WaitAsync(c);
                try
                {
                    var used = new DirectoryInfo(directory).EnumerateFiles().Sum(f => f.Length);
                    if (used + MaxAudioBytes > Math.Clamp(config.CacheLimitMb, 128, 16384) * 1024L * 1024)
                        throw new InvalidOperationException("Cache nhạc đã đạt giới hạn. Dọn cache tại Cài đặt hoặc tăng giới hạn trước khi tạo thêm.");
                    ledger = new MusicLedger { Submitted = true };
                    await SaveLedgerAsync(ledgerPath, ledger, c);
                }
                finally { _cacheGate.Release(); }
                progress?.Report("Đang gửi yêu cầu tạo nhạc…");
                if (request.Provider == "elevenlabs")
                {
                    var body = new JsonObject { ["prompt"] = request.Prompt, ["music_length_ms"] = request.DurationSeconds * 1000,
                        ["model_id"] = model, ["force_instrumental"] = request.Instrumental };
                    using var submit = AiHttp.Json(HttpMethod.Post, "https://api.elevenlabs.io/v1/music?output_format=mp3_44100_128", body);
                    submit.Headers.TryAddWithoutValidation("xi-api-key", key);
                    using var result = await SendAsync(submit, request.Provider, c);
                    ledger.RemoteId = result.Headers.TryGetValues("song-id", out var ids) ? ids.FirstOrDefault() : null;
                    await SaveLedgerAsync(ledgerPath, ledger, CancellationToken.None);
                    await SaveAudioAsync(result, stem + ".mp3", c);
                }
                else
                {
                    using var submit = request.Provider == "stability" ? StableRequest(request, key!) : AceRequest(request, model!, key, config);
                    using var response = await SendAsync(submit, request.Provider, c);
                    var json = await ReadJsonAsync(response, c);
                    ledger.RemoteId = request.Provider == "stability" ? json["id"]?.GetValue<string>() : json["data"]?["task_id"]?.GetValue<string>();
                    if (string.IsNullOrWhiteSpace(ledger.RemoteId)) throw new InvalidOperationException("Máy chủ không trả mã tác vụ; không tự động gửi lại để tránh tính phí lặp.");
                    await SaveLedgerAsync(ledgerPath, ledger, CancellationToken.None);
                }
            }
            if (request.Provider != "elevenlabs")
            {
                progress?.Report("Đang chờ nhạc; mã tác vụ đã lưu để tiếp tục khi bị gián đoạn…");
                await PollAsync(request.Provider, key, ledger.RemoteId!, stem + ".mp3", c);
            }
            else if (!File.Exists(stem + ".mp3"))
                throw new InvalidOperationException("Eleven Music đã nhận yêu cầu nhưng file chưa tải xong. Mở thư viện ElevenLabs để tải bài; không tự gửi lại yêu cầu có thể tính phí.");
            ledger.Completed = true;
            await SaveLedgerAsync(ledgerPath, ledger, CancellationToken.None);
            return new(stem + ".mp3", request.Provider, model!, ledger.RemoteId, false);
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        { throw new InvalidOperationException("Tạo nhạc quá 45 phút. Tác vụ đã có mã sẽ được tiếp tục khi chạy lại cùng nội dung."); }
        catch (JsonException e)
        { throw new InvalidDataException("Dữ liệu tác vụ nhạc không hợp lệ. Không tự gửi lại yêu cầu; kiểm tra thư viện nhà cung cấp trước khi tạo mới.", e); }
        catch (HttpRequestException)
        { throw new InvalidOperationException("Kết nối dịch vụ nhạc bị gián đoạn. Không tự gửi lại yêu cầu tạo nhạc; tác vụ đã có mã được lưu để tiếp tục."); }
        finally { gate.Release(); }
    }

    private HttpRequestMessage StableRequest(MusicRequest r, string key)
    {
        var content = new MultipartFormDataContent();
        Add(content, "prompt", r.Prompt); Add(content, "duration", r.DurationSeconds); Add(content, "output_format", "mp3"); Add(content, "model", "stable-audio-3");
        if (r.Seed.HasValue) Add(content, "seed", r.Seed.Value);
        var remix = !string.IsNullOrWhiteSpace(r.ReferenceAudioPath);
        if (remix) { Add(content, "strength", r.Strength); AddAudio(content, "audio", r.ReferenceAudioPath!); }
        var message = new HttpRequestMessage(HttpMethod.Post, "https://api.stability.ai/v2beta/audio/stable-audio/" + (remix ? "audio-to-audio" : "text-to-audio")) { Content = content };
        message.Headers.TryAddWithoutValidation("Authorization", "Bearer " + key);
        message.Headers.TryAddWithoutValidation("Accept", "audio/*");
        return message;
    }

    private HttpRequestMessage AceRequest(MusicRequest r, string model, string? key, MusicSettings config)
    {
        var content = new MultipartFormDataContent();
        Add(content, "prompt", r.Prompt); Add(content, "lyrics", r.Instrumental ? "[Instrumental]" : r.Lyrics ?? "");
        Add(content, "audio_duration", r.DurationSeconds); Add(content, "batch_size", 1); Add(content, "audio_format", "mp3");
        Add(content, "thinking", config.AceStepThinking ? "true" : "false");
        if (!string.IsNullOrWhiteSpace(model)) Add(content, "model", model);
        Add(content, "use_random_seed", r.Seed.HasValue ? "false" : "true");
        if (r.Seed.HasValue) Add(content, "seed", r.Seed.Value);
        if (!string.IsNullOrWhiteSpace(r.ReferenceAudioPath))
        { Add(content, "task_type", "cover"); Add(content, "audio_cover_strength", r.Strength); AddAudio(content, "src_audio", r.ReferenceAudioPath); }
        var message = new HttpRequestMessage(HttpMethod.Post, AceBase() + "/release_task") { Content = content };
        if (key is not null) message.Headers.TryAddWithoutValidation("Authorization", "Bearer " + key);
        return message;
    }

    private async Task PollAsync(string provider, string? key, string id, string path, CancellationToken ct)
    {
        while (true)
        {
            ct.ThrowIfCancellationRequested();
            using var request = provider == "stability"
                ? AiHttp.Json(HttpMethod.Get, "https://api.stability.ai/v2beta/audio/results/" + Uri.EscapeDataString(id), null, bearer: key)
                : AiHttp.Json(HttpMethod.Post, AceBase() + "/query_result", new JsonObject { ["task_id_list"] = new JsonArray(id) }, bearer: key);
            if (provider == "stability") request.Headers.TryAddWithoutValidation("Accept", "audio/*");
            using var response = await SendAsync(request, provider, ct);
            if (provider == "stability" && response.StatusCode == HttpStatusCode.OK)
            { await SaveAudioAsync(response, path, ct); return; }
            if (provider == "ace-step")
            {
                var json = await ReadJsonAsync(response, ct);
                var item = (json["data"] as JsonArray)?.FirstOrDefault();
                var status = item?["status"]?.GetValue<int>();
                if (status == 2) throw new InvalidOperationException("ACE-Step báo tác vụ thất bại. Kiểm tra máy chủ rồi tạo phiên bản mới.");
                if (status == 1)
                {
                    var result = JsonNode.Parse(item?["result"]?.GetValue<string>() ?? "[]") as JsonArray;
                    var file = result?.FirstOrDefault()?["file"]?.GetValue<string>();
                    if (string.IsNullOrWhiteSpace(file)) throw new InvalidOperationException("ACE-Step không trả đường dẫn audio.");
                    var baseUri = new Uri(AceBase() + "/");
                    var uri = new Uri(baseUri, file);
                    if (uri.GetLeftPart(UriPartial.Authority) != baseUri.GetLeftPart(UriPartial.Authority) || uri.AbsolutePath != "/v1/audio")
                        throw new InvalidOperationException("ACE-Step trả URL audio ngoài máy chủ đã cấu hình.");
                    using var download = AiHttp.Json(HttpMethod.Get, uri.AbsoluteUri, null, bearer: key);
                    using var audio = await SendAsync(download, provider, ct);
                    await SaveAudioAsync(audio, path, ct); return;
                }
                if (status != 0) throw new InvalidOperationException("ACE-Step không nhận ra mã tác vụ đã lưu. Kiểm tra máy chủ trước khi tạo mới.");
            }
            else if (response.StatusCode != HttpStatusCode.Accepted)
                throw new InvalidOperationException("Stable Audio trả trạng thái tác vụ không hợp lệ.");
            await Task.Delay(TimeSpan.FromSeconds(provider == "stability" ? 10 : 3), ct);
        }
    }

    private async Task SaveAudioAsync(HttpResponseMessage response, string target, CancellationToken ct)
    {
        if (response.Content.Headers.ContentLength > MaxAudioBytes) throw new InvalidOperationException("File nhạc vượt giới hạn 100 MB.");
        var temporary = target + ".partial";
        await using (var input = await response.Content.ReadAsStreamAsync(ct))
        await using (var output = new FileStream(temporary, FileMode.Create, FileAccess.Write, FileShare.None, 65536, true))
        {
            var buffer = new byte[65536]; long size = 0; int count;
            while ((count = await input.ReadAsync(buffer, ct)) > 0)
            { size += count; if (size > MaxAudioBytes) throw new InvalidOperationException("File nhạc vượt giới hạn 100 MB."); await output.WriteAsync(buffer.AsMemory(0, count), ct); }
            if (size < 128) throw new InvalidOperationException("Máy chủ trả file âm thanh rỗng hoặc hỏng.");
        }
        var media = await probe.ProbeAsync(temporary, ct);
        if (media.Audio is null || media.Duration <= TimeSpan.Zero) throw new InvalidOperationException("Kết quả không phải audio có thể phát.");
        File.Move(temporary, target, true);
    }

    private async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, string provider, CancellationToken ct)
    {
        var response = await http.Get("music").SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct);
        if (response.IsSuccessStatusCode) return response;
        var status = (int)response.StatusCode; response.Dispose();
        throw new InvalidOperationException($"Dịch vụ {provider} trả HTTP {status}. Kiểm tra quyền, hạn mức và tham số. Yêu cầu tạo nhạc không được tự gửi lại.");
    }

    private async Task<string> GetKeyAsync(string provider, CancellationToken ct) =>
        await OptionalKeyAsync(provider, ct) ?? throw new InvalidOperationException($"Nhập API key {provider} tại Cài đặt → API key.");

    private async Task<string?> OptionalKeyAsync(string provider, CancellationToken ct)
    {
        var available = (await secrets.ListAsync(ApiKeyPool.Scope, ct)).Where(x => x.Status == "ok" &&
            (x.Key.Name == provider || x.Key.Name.StartsWith(provider + "#", StringComparison.Ordinal))).OrderBy(x => x.Key.Name);
        foreach (var info in available)
            if (await secrets.GetAsync(info.Key, ct) is { Length: > 0 } value) return value;
        return null;
    }

    private string AceBase()
    {
        var value = settings.Get<MusicSettings>("ai.music").AceStepUrl.Trim().TrimEnd('/');
        if (!Uri.TryCreate(value, UriKind.Absolute, out var uri) || !uri.IsLoopback || uri.Scheme != "http" ||
            uri.Port is 18089 or 18090 or 18091 || uri.AbsolutePath != "/" || !string.IsNullOrEmpty(uri.Query) || !string.IsNullOrEmpty(uri.UserInfo) || !string.IsNullOrEmpty(uri.Fragment))
            throw new InvalidOperationException("ACE-Step phải dùng HTTP loopback riêng (ví dụ http://127.0.0.1:8001), không dùng cổng TTS 18089–18091.");
        return value;
    }

    private static MusicProviderInfo Provider(string id) => Providers.FirstOrDefault(x => x.Id == id)
        ?? throw new InvalidOperationException("Chọn Eleven Music, Stable Audio hoặc ACE-Step; Suno dùng kết nối chính thức riêng.");

    private static void Validate(MusicRequest r, MusicProviderInfo p)
    {
        if (string.IsNullOrWhiteSpace(r.Prompt) || r.Prompt.Length > (r.Provider == "elevenlabs" ? 4100 : 10000))
            throw new InvalidOperationException("Mô tả nhạc trống hoặc quá dài (Eleven: 4100, dịch vụ khác: 10000 ký tự).");
        if (r.DurationSeconds < p.MinDurationSeconds || r.DurationSeconds > p.MaxDurationSeconds)
            throw new InvalidOperationException($"{p.Name} nhận thời lượng {p.MinDurationSeconds}–{p.MaxDurationSeconds} giây.");
        if (!double.IsFinite(r.Strength) || r.Strength < 0 || r.Strength > 1 || r.Seed < 0)
            throw new InvalidOperationException("Độ biến đổi phải từ 0 đến 1; seed không âm.");
        if (!p.SupportsLyrics && !string.IsNullOrWhiteSpace(r.Lyrics))
            throw new InvalidOperationException("Dịch vụ này chưa hỗ trợ lời bài hát riêng trong app; mô tả phong cách bằng prompt hoặc chọn ACE-Step/Suno.");
        if (r.Provider == "elevenlabs" && r.Seed.HasValue)
            throw new InvalidOperationException("Eleven Music không nhận seed khi tạo bằng prompt; để trống seed.");
        if (r.Instrumental && !string.IsNullOrWhiteSpace(r.Lyrics))
            throw new InvalidOperationException("Bỏ chọn Không lời trước khi nhập lời bài hát.");
        if (!string.IsNullOrWhiteSpace(r.ReferenceAudioPath))
        {
            if (!p.SupportsReference) throw new InvalidOperationException("Dịch vụ này chưa hỗ trợ phối lại từ file trong app.");
            var source = new FileInfo(r.ReferenceAudioPath);
            if (!source.Exists || source.Length == 0 || source.Length > MaxAudioBytes) throw new InvalidOperationException("File mẫu phải tồn tại và nhỏ hơn 100 MB.");
            if (r.Provider == "stability" && Path.GetExtension(source.Name).ToLowerInvariant() is not (".mp3" or ".wav"))
                throw new InvalidOperationException("Stable Audio nhận mẫu MP3 hoặc WAV.");
        }
    }

    private static void Add(MultipartFormDataContent content, string name, object value) =>
        content.Add(new StringContent(Convert.ToString(value, CultureInfo.InvariantCulture) ?? ""), name);
    private static void AddAudio(MultipartFormDataContent content, string name, string path)
    {
        var file = new StreamContent(File.OpenRead(path));
        file.Headers.ContentType = new(Path.GetExtension(path).Equals(".wav", StringComparison.OrdinalIgnoreCase) ? "audio/wav" : "audio/mpeg");
        content.Add(file, name, Path.GetFileName(path));
    }
    private static async Task<JsonNode> ReadJsonAsync(HttpResponseMessage response, CancellationToken ct)
    {
        await response.Content.LoadIntoBufferAsync(4 * 1024 * 1024, ct);
        return JsonNode.Parse(await response.Content.ReadAsStringAsync(ct)) ?? throw new InvalidOperationException("Máy chủ không trả JSON hợp lệ.");
    }
    private static async Task SaveLedgerAsync(string path, MusicLedger ledger, CancellationToken ct)
    {
        await File.WriteAllTextAsync(path + ".tmp", JsonSerializer.Serialize(ledger), ct);
        File.Move(path + ".tmp", path, true);
    }
    private sealed class MusicLedger
    {
        public bool Submitted { get; set; }
        public string? RemoteId { get; set; }
        public bool Completed { get; set; }
    }
}
