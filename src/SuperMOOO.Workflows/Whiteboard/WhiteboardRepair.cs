using System.Collections.Concurrent;
using SuperMOOO.Workflows.Steps;

namespace SuperMOOO.Workflows.Whiteboard;

/// <summary>Một cảnh trong thư mục sửa cảnh; đường dẫn tương đối so với thư mục <c>repair</c>.</summary>
public sealed record RepairScene(string Image, string Audio, double Duration, bool Locked);

/// <summary>Trạng thái sửa cảnh của một video: input gốc của job (thương hiệu, giọng, khung…), kịch bản và tài sản từng cảnh.</summary>
public sealed class RepairProject
{
    public int Version { get; set; } = 1;
    public string JobId { get; set; } = "";
    public JsonObject Input { get; set; } = [];
    public WhiteboardScript Script { get; set; } = null!;
    public List<RepairScene> Scenes { get; set; } = [];
}

public sealed record RepairSceneInfo(int Index, string Narration, string ImagePrompt, string ImagePath, string AudioPath, double Duration, bool Locked, bool Pending);

public sealed record RepairProjectInfo(string Dir, string Title, IReadOnlyList<RepairSceneInfo> Scenes);

/// <summary>
/// Thư mục <c>&lt;thư mục video&gt;\repair</c> do bước xuất bản ghi thêm (state.json + images/audio/clips): bản sao bền của tài sản từng cảnh,
/// vì thư mục làm việc của job (cache\jobs) bị dọn theo hạn. Video cũ không có thư mục này thì không sửa cảnh được; định dạng cũ không đổi.
/// </summary>
internal static class RepairStore
{
    private static readonly ConcurrentDictionary<string, SemaphoreSlim> Locks = new(StringComparer.OrdinalIgnoreCase);

    public static string Dir(string videoFolder) => Path.Combine(videoFolder, "repair");

    public static string StateFile(string repairDir) => Path.Combine(repairDir, "state.json");

    public static string Clip(string repairDir, int index) => Path.Combine(repairDir, "clips", $"scene_{index + 1:000}.mp4");

    public static async Task<IDisposable> LockAsync(string repairDir, CancellationToken ct)
    {
        var gate = Locks.GetOrAdd(Path.GetFullPath(repairDir), _ => new SemaphoreSlim(1, 1));
        await gate.WaitAsync(ct);
        return new Release(gate);
    }

    private sealed class Release(SemaphoreSlim gate) : IDisposable
    {
        public void Dispose() => gate.Release();
    }

    public static async Task<RepairProject?> LoadAsync(string repairDir, CancellationToken ct)
    {
        var file = StateFile(repairDir);
        if (!File.Exists(file)) return null;
        return JsonSerializer.Deserialize<RepairProject>(await File.ReadAllTextAsync(file, ct), PipelineResult.Json);
    }

    public static Task SaveAsync(string repairDir, RepairProject project, CancellationToken ct) =>
        File.WriteAllTextAsync(StateFile(repairDir), JsonSerializer.Serialize(project, PipelineResult.Json), ct);

    /// <summary>Chụp tài sản của job vừa xuất xong; đã có state.json (sửa cảnh dựng lại) thì giữ nguyên, không ghi đè cờ khoá.</summary>
    public static async Task SnapshotAsync(StepContext c, string videoFolder, WhiteboardScript script, IReadOnlyList<string> images,
        IReadOnlyList<SceneAudio> audio, IReadOnlyList<SceneClip> clips, CancellationToken ct)
    {
        var dir = Dir(videoFolder);
        if (File.Exists(StateFile(dir))) return;
        var scenes = new List<RepairScene>();
        for (var i = 0; i < images.Count; i++)
        {
            var n = $"{i + 1:000}";
            var image = Path.Combine("images", $"scene_{n}{Path.GetExtension(images[i])}");
            var wav = Path.Combine("audio", $"scene_{n}{Path.GetExtension(audio[i].Path)}");
            Copy(images[i], Path.Combine(dir, image));
            Copy(audio[i].Path, Path.Combine(dir, wav));
            Copy(clips[i].Path, Clip(dir, i));
            scenes.Add(new RepairScene(image, wav, audio[i].Duration, false));
        }

        await SaveAsync(dir, new RepairProject { JobId = c.JobId, Input = (JsonObject)c.Input.DeepClone(), Script = script, Scenes = scenes }, ct);
    }

    private static void Copy(string from, string to)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(to)!);
        File.Copy(from, to, overwrite: true);
    }
}

/// <summary>S18 "Sửa cảnh": đọc danh sách cảnh của video đã dựng, khoá cảnh, xếp job sửa một cảnh (Interactive) hoặc dựng lại video (Normal).</summary>
[Service]
public sealed class WhiteboardRepairService(IJobQueue jobs)
{
    public async Task<RepairProjectInfo?> LoadAsync(string videoFolder, CancellationToken ct = default)
    {
        var dir = RepairStore.Dir(videoFolder);
        if (await RepairStore.LoadAsync(dir, ct) is not { } p || p.Script is null) return null;
        var scenes = p.Scenes.Select((s, i) => new RepairSceneInfo(i + 1, p.Script.Scenes[i].Narration, p.Script.Scenes[i].ImagePrompt,
            Path.Combine(dir, s.Image), Path.Combine(dir, s.Audio), s.Duration, s.Locked, !File.Exists(RepairStore.Clip(dir, i)))).ToList();
        return new RepairProjectInfo(dir, p.Script.Title, scenes);
    }

    public async Task SetLockedAsync(string repairDir, int index, bool locked, CancellationToken ct = default)
    {
        using var _ = await RepairStore.LockAsync(repairDir, ct);
        var p = await RepairStore.LoadAsync(repairDir, ct) ?? throw new InvalidOperationException("Video này chưa có dữ liệu sửa cảnh.");
        p.Scenes[index - 1] = p.Scenes[index - 1] with { Locked = locked };
        await RepairStore.SaveAsync(repairDir, p, ct);
    }

    public Task<string> RegenerateImageAsync(string repairDir, int index, string imagePrompt, CancellationToken ct = default) =>
        EnqueueAsync($"Tạo lại ảnh cảnh {index}", new WhiteboardRepairOptions { Dir = repairDir, Op = "image", Index = index, ImagePrompt = imagePrompt }, JobPriority.Interactive, ct);

    public Task<string> RewriteVoiceAsync(string repairDir, int index, string narration, CancellationToken ct = default) =>
        EnqueueAsync($"Sửa lời cảnh {index}", new WhiteboardRepairOptions { Dir = repairDir, Op = "voice", Index = index, Narration = narration }, JobPriority.Interactive, ct);

    public Task<string> RebuildAsync(string repairDir, CancellationToken ct = default) =>
        EnqueueAsync("Dựng lại video vẽ tay", new WhiteboardRepairOptions { Dir = repairDir, Op = "rebuild" }, JobPriority.Normal, ct);

    private Task<string> EnqueueAsync(string title, WhiteboardRepairOptions o, int priority, CancellationToken ct)
    {
        var input = new JsonObject { ["stepOptions"] = new JsonObject { ["repair"] = PipelineResult.Node(o) } };
        return jobs.EnqueueAsync(new JobRequest(JobTypes.Pipeline, title, PipelineResult.Pipeline("whiteboard_repair", input), JobLane.Cloud, priority), ct);
    }
}
