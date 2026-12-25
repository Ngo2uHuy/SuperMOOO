using SuperMOOO.Media.MotionGraphics;

namespace SuperMOOO.Workflows.Timeline;

/// <summary>Xếp job render đồ hoạ động. Bản xem trước (ngắn, người dùng đang chờ) chạy ưu tiên Interactive vào cache;
/// bản chèn timeline chạy Normal vào thư mục đầu ra để dự án tham chiếu lâu dài.</summary>
[Service]
public sealed class MotionGraphicsService(IJobQueue jobs, ISettingsStore settings, AppPaths paths)
{
    public const string JobType = "motion.render";

    public Task<string> EnqueueAsync(MotionRenderRequest request, CancellationToken ct = default)
    {
        var ext = request.Transparent && !request.Preview ? ".mov" : ".mp4";
        var folder = request.Preview ? paths.CacheDir("motion-preview")
            : Path.Combine(AppPaths.OutputRootFor(settings.Get<PathsSettings>("paths").OutputRoot), "MotionGraphics");
        Directory.CreateDirectory(folder);
        var output = Path.Combine(folder, $"{request.TemplateId}-{DateTime.Now:yyyyMMdd-HHmmss}-{Guid.NewGuid().ToString("N")[..6]}{ext}");
        var payload = new JsonObject { ["request"] = JsonSerializer.SerializeToNode(request), ["output"] = output };
        return jobs.EnqueueAsync(new JobRequest(JobType, (request.Preview ? "Xem trước đồ hoạ: " : "Dựng đồ hoạ: ") + request.TemplateId, payload, JobLane.Media,
            request.Preview ? JobPriority.Interactive : JobPriority.Normal), ct);
    }
}

[Service(As = [typeof(IJobHandler)])]
public sealed class MotionGraphicsJobHandler(MotionGraphicsRenderer renderer) : IJobHandler
{
    public string Type => MotionGraphicsService.JobType;

    public async Task<JsonNode?> RunAsync(JobContext context, CancellationToken ct)
    {
        var request = context.Payload["request"].Deserialize<MotionRenderRequest>() ?? throw new InvalidDataException("Thiếu yêu cầu đồ hoạ.");
        var output = context.Payload["output"]?.GetValue<string>() ?? throw new InvalidDataException("Thiếu đường dẫn xuất.");
        await renderer.RenderAsync(request, output, context.Progress, ct);
        return new JsonObject { ["path"] = output };
    }
}
