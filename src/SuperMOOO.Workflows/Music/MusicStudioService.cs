using SuperMOOO.AI.Image;
using SuperMOOO.AI.Llm;
using SuperMOOO.AI.Music;
using SuperMOOO.Workflows.Delivery;

namespace SuperMOOO.Workflows.Music;

[Service]
public sealed partial class MusicStudioService(IJobQueue jobs, LlmProviderRegistry llm, ImageProviderRegistry images,
    MusicService music, IMediaProbe probe, MusicRenderer renderer, DeliveryService delivery)
{
    public const string JobType = "music.studio";
    private static readonly SemaphoreSlim[] Gates = Enumerable.Range(0, 32).Select(_ => new SemaphoreSlim(1, 1)).ToArray();

    public Task SaveAsync(MusicProject project, string path, CancellationToken ct = default) => MusicProjectStore.SaveAsync(project, path, ct);
    public Task<MusicProject> LoadAsync(string path, CancellationToken ct = default) => MusicProjectStore.LoadAsync(path, ct);

    public async Task PlanAsync(MusicProject project, string path, int count, string? llmProvider = null, string? model = null, CancellationToken ct = default)
    {
        MusicProjectStore.Validate(project);
        if (string.IsNullOrWhiteSpace(project.Theme)) throw new ArgumentException("Nhập chủ đề playlist trước khi lập kế hoạch.");
        if (count is < 1 or > 100 || project.Tracks.Count + count > 100) throw new ArgumentException("Playlist tối đa 100 bài.");
        var provider = string.IsNullOrWhiteSpace(llmProvider) ? llm.Selected : llm.Get(llmProvider);
        while (count > 0)
        {
            var batch = Math.Min(count, 10);
            var system = "Bạn lập kế hoạch nhạc nguyên bản. Không mô phỏng một nghệ sĩ cụ thể, không chép lời nhạc có bản quyền. " +
                "Chỉ trả về JSON {\"tracks\":[{\"title\":\"...\",\"prompt\":\"...\",\"lyrics\":\"\",\"imagePrompt\":\"...\",\"durationSeconds\":120,\"instrumental\":true}]}. " +
                "Tên bài tiếng Việt, prompt nhạc/ảnh mô tả rõ phong cách, nhạc cụ, cảm xúc, bố cục ảnh 16:9 không chữ. " +
                "Nhạc không lời đặt lyrics rỗng; nếu người dùng yêu cầu có lời thì viết lời nguyên bản và instrumental=false. " +
                "Thời lượng từ 30 đến 300 giây.";
            var user = $"Chủ đề: {project.Theme}\nTạo đúng {batch} bài mới. Tránh trùng các tên đã có: {string.Join(", ", project.Tracks.Select(t => t.Title))}";
            var result = await provider.CompleteAsync(new LlmRequest([new(ChatRole.System, system), new(ChatRole.User, user)],
                Model: model, MaxTokens: 14000, Temperature: 0.8, JsonOutput: true), ct);
            var raw = result.Text.Trim();
            if (raw.StartsWith("```", StringComparison.Ordinal) && raw.EndsWith("```", StringComparison.Ordinal))
            {
                var newline = raw.IndexOf('\n');
                if (newline >= 0) raw = raw[(newline + 1)..^3].Trim();
            }
            JsonObject root;
            try { root = JsonNode.Parse(raw) as JsonObject ?? throw new JsonException(); }
            catch (JsonException e) { throw new InvalidDataException("LLM trả kế hoạch không phải JSON hợp lệ. Thử lập kế hoạch lại.", e); }
            if (root["tracks"] is not JsonArray array || array.Count != batch)
                throw new InvalidDataException($"LLM phải trả đúng {batch} bài nhạc.");
            var planned = new List<MusicTrack>();
            foreach (var item in array)
            {
                var title = Text(item, "title"); var prompt = Text(item, "prompt"); var imagePrompt = Text(item, "imagePrompt");
                if (title.Length is 0 or > 200 || prompt.Length is 0 or > 10000 || imagePrompt.Length is 0 or > 4000
                    || item?["durationSeconds"] is not JsonValue d || !d.TryGetValue<double>(out var duration)
                    || !double.IsFinite(duration) || duration is < 30 or > 300
                    || item["instrumental"] is not JsonValue b || !b.TryGetValue<bool>(out var instrumental))
                    throw new InvalidDataException("LLM trả bài nhạc thiếu tên/prompt/ảnh hoặc thời lượng, loại nhạc không hợp lệ.");
                var lyrics = Text(item, "lyrics");
                if (!instrumental && lyrics.Length == 0) throw new InvalidDataException("LLM trả bài có lời nhưng thiếu lời nhạc.");
                planned.Add(new MusicTrack { Title = title, Prompt = prompt, ImagePrompt = imagePrompt, Lyrics = lyrics,
                    Instrumental = instrumental, RequestedDurationSeconds = duration });
            }
            project.Tracks.AddRange(planned);
            await SaveAsync(project, path, ct);
            count -= batch;
        }
    }

    public async Task ImportAsync(MusicProject project, string path, IReadOnlyList<string> files, CancellationToken ct = default)
    {
        if (files.Count == 0 || files.Count + project.Tracks.Count > 100) throw new ArgumentException("Playlist tối đa 100 bài.");
        var assets = Path.Combine(MusicProjectStore.Assets(path, project), "audio");
        foreach (var file in files)
        {
            ct.ThrowIfCancellationRequested();
            var info = await probe.ProbeAsync(file, ct);
            if (info.Audio is null || info.Duration.TotalSeconds is <= 0 or > 14400)
                throw new InvalidDataException($"{Path.GetFileName(file)} cần có audio với thời lượng trên 0 và tối đa 4 giờ.");
            var copy = await MusicProjectStore.CopyAssetAsync(file, assets, ct);
            project.Tracks.Add(new MusicTrack { Title = Path.GetFileNameWithoutExtension(file), AudioPath = copy,
                DurationSeconds = info.Duration.TotalSeconds, RequestedDurationSeconds = Math.Min(3600, Math.Max(1, info.Duration.TotalSeconds)),
                ProviderId = "import", LicenseNote = "Người dùng tự xác nhận quyền sử dụng file đã nhập." });
            await SaveAsync(project, path, ct);
        }
    }

    public async Task GenerateMusicAsync(MusicProject project, string path, IProgress<ProgressInfo>? progress = null, CancellationToken ct = default)
    {
        MusicProjectStore.Validate(project);
        if (project.Tracks.Count == 0) throw new InvalidOperationException("Thêm bài nhạc trước khi tạo.");
        var assets = Path.Combine(MusicProjectStore.Assets(path, project), "audio");
        var total = project.Tracks.Count;
        var finished = 0;
        var saveLock = new SemaphoreSlim(1, 1);
        // Chạy song song tối đa bằng số job lane Cloud mặc định; mỗi bài chỉ ghi vào track của nó, lưu dự án tuần tự qua saveLock.
        using var slots = new SemaphoreSlim(2);
        await Task.WhenAll(project.Tracks.Select(async (track, i) =>
        {
            await slots.WaitAsync(ct);
            try
            {
                ct.ThrowIfCancellationRequested();
                if (track.ProviderId == "import")
                {
                    if (!File.Exists(track.AudioPath)) throw new FileNotFoundException($"Không tìm thấy nhạc đã nhập: {track.Title}", track.AudioPath);
                    return;
                }
                var sourceHash = string.IsNullOrWhiteSpace(track.SourceAudioPath) ? null : await MusicProjectStore.FileHashAsync(track.SourceAudioPath, ct);
                var request = new MusicRequest(track.ProviderId, track.Prompt, track.Lyrics, checked((int)Math.Round(track.RequestedDurationSeconds)),
                    track.Instrumental, track.SourceAudioPath, track.Strength, track.Seed, track.Model);
                var key = MusicProjectStore.Hash(new { request, sourceHash });
                if (track.GenerationKey != key || !File.Exists(track.AudioPath))
                {
                    var result = await music.GenerateAsync(request, new InlineProgress<string>(message =>
                        progress?.Report(new ProgressInfo((double)Volatile.Read(ref finished) / total, $"Bài {i + 1}/{total}: {message}"))), ct);
                    var info = await probe.ProbeAsync(result.Path, ct);
                    if (info.Audio is null || info.Duration.TotalSeconds <= 0) throw new InvalidDataException("Provider không trả file nhạc hợp lệ.");
                    track.AudioPath = await MusicProjectStore.CopyAssetAsync(result.Path, assets, ct);
                    track.DurationSeconds = info.Duration.TotalSeconds;
                    track.Model = result.Model;
                    track.ProviderTaskId = result.RemoteId;
                    track.GenerationKey = MusicProjectStore.Hash(new { request = request with { Model = result.Model }, sourceHash });
                    track.LicenseNote = "Quyền thương mại phụ thuộc gói tài khoản và điều khoản provider tại thời điểm tạo; kiểm tra trước khi đăng.";
                    track.ManifestPath = Path.Combine(MusicProjectStore.Assets(path, project), track.Id + ".json");
                    await MusicProjectStore.WriteJsonAsync(track.ManifestPath, track, ct);
                    await saveLock.WaitAsync(ct);
                    try { await SaveAsync(project, path, ct); }
                    finally { saveLock.Release(); }
                }
                progress?.Report(new ProgressInfo((double)Interlocked.Increment(ref finished) / total, $"Đã tạo nhạc {finished}/{total}"));
            }
            finally { slots.Release(); }
        }));
    }

    public async Task GenerateImagesAsync(MusicProject project, string path, string? provider = null, IProgress<ProgressInfo>? progress = null, CancellationToken ct = default)
    {
        MusicProjectStore.Validate(project);
        if (project.Tracks.Count == 0) throw new InvalidOperationException("Thêm bài nhạc trước khi tạo ảnh.");
        var assets = Path.Combine(MusicProjectStore.Assets(path, project), "images");
        for (var i = 0; i < project.Tracks.Count; i++)
        {
            ct.ThrowIfCancellationRequested();
            var track = project.Tracks[i];
            if (string.IsNullOrWhiteSpace(track.ImagePrompt))
            {
                if (File.Exists(track.ImagePath)) continue;
                throw new InvalidOperationException($"Bài {track.Title} chưa có prompt ảnh hoặc ảnh được chọn.");
            }
            var selected = provider ?? track.ImageProviderId;
            var generator = string.IsNullOrWhiteSpace(selected) ? images.Selected : images.Get(selected);
            var request = new ImageRequest(track.ImagePrompt, 1536, 864, track.Seed, Model: track.ImageModel);
            var key = MusicProjectStore.Hash(new { request, provider = generator.Id });
            if (track.ImageGenerationKey != key || !File.Exists(track.ImagePath))
            {
                progress?.Report(new ProgressInfo((double)i / project.Tracks.Count, $"Đang tạo ảnh {i + 1}/{project.Tracks.Count}"));
                var result = await generator.GenerateAsync(request, ct);
                track.ImagePath = await MusicProjectStore.CopyAssetAsync(result.Path, assets, ct);
                track.ImageProviderId = generator.Id;
                track.ImageGenerationKey = key;
                await SaveAsync(project, path, ct);
            }
            progress?.Report(new ProgressInfo((double)(i + 1) / project.Tracks.Count, $"Đã tạo ảnh {i + 1}/{project.Tracks.Count}"));
        }
    }

    public Task RenderAsync(MusicProject project, string path, IProgress<ProgressInfo>? progress = null, CancellationToken ct = default) =>
        renderer.RenderAsync(project, path, progress, ct);

    public async Task<string> EnqueueRenderAsync(string projectPath, CancellationToken ct = default)
    {
        var project = await LoadAsync(projectPath, ct);
        return await jobs.EnqueueAsync(new JobRequest(JobType, $"Dựng nhạc: {project.Title}",
            new JsonObject { ["projectPath"] = Path.GetFullPath(projectPath), ["render"] = true }, JobLane.Media, Owner: JobOwner.Screen("S25")), ct);
    }

    public async Task<string> EnqueueGenerationAsync(string projectPath, bool generateMusic, bool generateImages, string? imageProviderId = null, CancellationToken ct = default)
    {
        if (!generateMusic && !generateImages) throw new ArgumentException("Chọn tạo nhạc hoặc tạo ảnh.");
        var project = await LoadAsync(projectPath, ct);
        return await jobs.EnqueueAsync(new JobRequest(JobType, $"Tạo nhạc/ảnh: {project.Title}", new JsonObject
        { ["projectPath"] = Path.GetFullPath(projectPath), ["music"] = generateMusic, ["images"] = generateImages,
            ["imageProvider"] = imageProviderId }, JobLane.Cloud, Owner: JobOwner.Screen("S25")), ct);
    }

    public async Task<int> ScheduleAsync(MusicProject project, DeliveryOptions options, CancellationToken ct = default)
    {
        MusicProjectStore.Validate(project);
        if (!File.Exists(project.OutputVideoPath)) throw new InvalidOperationException("Dựng playlist trước khi xếp lịch đăng.");
        if (project.RenderFingerprint != MusicProjectStore.RenderFingerprint(project))
            throw new InvalidOperationException("Playlist đã thay đổi hoặc chưa được kiểm chứng sau lần dựng trước. Dựng lại video trước khi xếp lịch đăng.");
        await delivery.ValidateAsync(options, ct);
        var hash = await MusicProjectStore.FileHashAsync(project.OutputVideoPath!, ct);
        return await delivery.PlanAsync(new DeliveryPlan("music_studio", project.Id, project.OutputVideoPath!, "music:" + hash,
            string.IsNullOrWhiteSpace(options.Title) ? project.Title : options.Title,
            string.IsNullOrWhiteSpace(options.Caption) ? MusicRenderer.Description(project) : options.Caption,
            options.Privacy, options.Mode, options.DestinationIds,
            new SchedulePacing(options.DelayMinutes, options.SpacingMinutes, options.DailyLimit)), ct);
    }

    internal static SemaphoreSlim Gate(string path) => Gates[(uint)StringComparer.OrdinalIgnoreCase.GetHashCode(Path.GetFullPath(path)) % (uint)Gates.Length];
    private static string Text(JsonNode? node, string key) => node?[key] is JsonValue v && v.TryGetValue<string>(out var s) ? s.Trim() : "";

    private sealed class InlineProgress<T>(Action<T> report) : IProgress<T>
    {
        public void Report(T value) => report(value);
    }
}

[Service(As = [typeof(IJobHandler)])]
public sealed class MusicStudioJobHandler(IServiceProvider services) : IJobHandler
{
    public string Type => MusicStudioService.JobType;

    public async Task<JsonNode?> RunAsync(JobContext context, CancellationToken ct)
    {
        // JobQueue tạo toàn bộ handler; chỉ lấy dịch vụ cần queue sau khi queue đã khởi tạo.
        var studio = services.GetRequiredService<MusicStudioService>();
        var path = context.Payload["projectPath"]?.GetValue<string>() ?? throw new InvalidDataException("Thiếu đường dẫn dự án nhạc.");
        var gate = MusicStudioService.Gate(path);
        await gate.WaitAsync(ct);
        try
        {
            var project = await studio.LoadAsync(path, ct);
            if (context.Payload["music"]?.GetValue<bool>() == true) await studio.GenerateMusicAsync(project, path, context.Progress, ct);
            if (context.Payload["images"]?.GetValue<bool>() == true)
                await studio.GenerateImagesAsync(project, path, context.Payload["imageProvider"]?.GetValue<string>(), context.Progress, ct);
            IReadOnlyList<string> warnings = [];
            if (context.Payload["render"]?.GetValue<bool>() == true)
            {
                await studio.RenderAsync(project, path, context.Progress, ct);
                if (project.OutputVideoPath is { } video)
                    warnings = await Media.Ffmpeg.ExportPlan.CheckAsync(services.GetRequiredService<IMediaProbe>(), project.Render.Export, video, null, ct);
            }
            return new JsonObject { ["projectPath"] = path, ["outputPath"] = project.OutputVideoPath,
                ["state"] = warnings.Count > 0 ? new JsonObject { ["warnings"] = string.Join('\n', warnings) } : null };
        }
        finally { gate.Release(); }
    }
}
