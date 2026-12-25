using SuperMOOO.Media.Render;

namespace SuperMOOO.Workflows.Timeline;

[Service]
public sealed class TimelineExportService(IJobQueue jobs, AppPaths paths)
{
    public const string JobType = "timeline.export";

    /// <summary>Ghi bản chụp dự án rồi xếp job xuất; bản chụp giữ cho mỗi lần xuất độc lập với chỉnh sửa về sau.</summary>
    public async Task<string> EnqueueAsync(TimelineProject project, string output, CancellationToken ct = default)
    {
        var snapshot = Path.Combine(paths.CacheDir("timeline-export"), Guid.NewGuid().ToString("N") + ".aivtimeline");
        await TimelineProjectFile.SaveAsync(project, snapshot, ct);
        return await jobs.EnqueueAsync(new JobRequest(JobType, $"Xuất timeline: {Path.GetFileName(output)}",
            new JsonObject { ["projectPath"] = snapshot, ["output"] = Path.GetFullPath(output) }, JobLane.Media, Owner: JobOwner.Screen("S17")), ct);
    }
}

[Service(As = [typeof(IJobHandler)])]
public sealed class TimelineExportJobHandler(TimelineRenderer renderer, IMediaProbe probe, Quality.OutputQualityService quality) : IJobHandler
{
    public string Type => TimelineExportService.JobType;

    public async Task<JsonNode?> RunAsync(JobContext context, CancellationToken ct)
    {
        var path = context.Payload["projectPath"]?.GetValue<string>() ?? throw new InvalidDataException("Thiếu dự án timeline.");
        var output = context.Payload["output"]?.GetValue<string>() ?? throw new InvalidDataException("Thiếu đường dẫn xuất.");
        var project = await TimelineProjectFile.LoadAsync(path, ct);
        await renderer.RenderAsync(project, output, false, context.Progress, ct);
        try { File.Delete(path); } catch (IOException) { }
        // Cùng dạng state.warnings của pipeline để màn hiện cảnh báo "Xuất cho" khi xong.
        var warnings = (await Media.Ffmpeg.ExportPlan.CheckAsync(probe, project.Export, output, null, ct)).ToList();
        try
        {
            var report = await quality.CheckAsync(output, new Media.Quality.QaOptions(project.Duration, Export: project.Export), null, null, null, ct);
            warnings.AddRange(report.Problems.Select(p => p.Line));
        }
        catch (Exception e) when (e is not OperationCanceledException)
        {
            warnings.Add("Không kiểm tra được thành phẩm: " + e.Message);
        }
        return new JsonObject { ["path"] = output, ["state"] = warnings.Count > 0 ? new JsonObject { ["warnings"] = string.Join('\n', warnings) } : null };
    }
}
