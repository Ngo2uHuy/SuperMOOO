using System.ComponentModel.DataAnnotations;
using System.Security.Cryptography;
using System.Text;
using SuperMOOO.AI.Image;
using SuperMOOO.AI.Tts;
using SuperMOOO.Workflows.TtsStudio;
using SuperMOOO.Workflows.Whiteboard;

namespace SuperMOOO.Workflows.Steps;

public sealed class WhiteboardRepairOptions
{
    [Required] public string Dir { get; set; } = "";
    /// <summary>image = tạo lại ảnh một cảnh; voice = sửa lời và đọc lại một cảnh; rebuild = ghép lại video, chỉ dựng lại cảnh đã đổi.</summary>
    [RegularExpression("image|voice|rebuild", ErrorMessage = "Thao tác phải là image, voice hoặc rebuild.")] public string Op { get; set; } = "rebuild";
    public int Index { get; set; }
    public string? Narration { get; set; }
    public string? ImagePrompt { get; set; }
}

/// <summary>
/// Sửa cảnh của video vẽ tay đã dựng: chỉ gọi AI (ảnh/giọng) cho đúng cảnh được chọn, xoá clip cảnh đó; "rebuild" chạy lại bước dựng + xuất
/// với thư mục repair làm thư mục làm việc nên clip cảnh còn nguyên được tái dùng (bước dựng bỏ qua clip đã có), phụ đề/thời lượng tính lại theo wav hiện tại.
/// </summary>
public sealed class WhiteboardRepairStep(ImageProviderRegistry images, VoiceSpeed voice, WhiteboardRenderStep render, WhiteboardFinalizeStep finalize,
    IntroOutroStep introOutro, WhiteboardPreviewFeed preview) : PipelineStep<WhiteboardRepairOptions>
{
    public override string Kind => "whiteboard_repair";

    protected override async Task<StepOutput> RunAsync(StepContext c, WhiteboardRepairOptions o, CancellationToken ct)
    {
        using var gate = await RepairStore.LockAsync(o.Dir, ct);
        var project = await RepairStore.LoadAsync(o.Dir, ct) ?? throw new InvalidOperationException("Video này chưa có dữ liệu sửa cảnh (chỉ video dựng sau khi có tính năng này).");
        if (o.Op == "rebuild") return await RebuildAsync(c, o, project, ct);

        var i = o.Index - 1;
        if (i < 0 || i >= project.Scenes.Count) throw new ArgumentException($"Không có cảnh {o.Index}.");
        if (project.Scenes[i].Locked) throw new InvalidOperationException($"Cảnh {o.Index} đang khoá, mở khoá trước khi sửa.");
        if (o.Op == "image") await RegenerateImageAsync(o, project, i, ct);
        else await RewriteVoiceAsync(o, project, i, ct);

        // Xoá clip để lần dựng lại chỉ vẽ lại đúng cảnh này.
        File.Delete(RepairStore.Clip(o.Dir, i));
        await RepairStore.SaveAsync(o.Dir, project, ct);
        return Io.Out([("repairOp", o.Op), ("repairScene", o.Index.ToString(CultureInfo.InvariantCulture))]);
    }

    private async Task RegenerateImageAsync(WhiteboardRepairOptions o, RepairProject p, int i, CancellationToken ct)
    {
        var scenePrompt = string.IsNullOrWhiteSpace(o.ImagePrompt) ? p.Script.Scenes[i].ImagePrompt : o.ImagePrompt.Trim();
        var options = StepOptions<SceneImagesOptions>(p.Input, "images");
        var provider = options.Provider is { Length: > 0 } id ? images.Get(id) : images.Selected;
        var aspect = p.Input["aspect"]?.GetValue<string>() ?? "16:9";
        var (width, height) = aspect == "9:16" ? (864, 1536) : (1536, 864);
        var style = WhiteboardStyles.ArtPrompt(p.Input["style"]?.GetValue<string>());
        // Seed ngẫu nhiên: giữ nguyên prompt mà dùng seed theo prompt thì ra lại đúng ảnh cũ.
        var result = await provider.GenerateAsync(new ImageRequest($"{scenePrompt}, {style}", width, height, Random.Shared.Next(), null, options.Model), ct);
        var rel = Path.Combine("images", $"scene_{i + 1:000}_{DateTime.Now:HHmmssfff}{Path.GetExtension(result.Path)}");
        File.Copy(result.Path, Path.Combine(o.Dir, rel), overwrite: true);
        TryDelete(Path.Combine(o.Dir, p.Scenes[i].Image));
        p.Scenes[i] = p.Scenes[i] with { Image = rel };
        var scenes = p.Script.Scenes.ToList();
        scenes[i] = scenes[i] with { ImagePrompt = scenePrompt };
        p.Script = p.Script with { Scenes = scenes };
        preview.Publish(Path.Combine(o.Dir, rel));
    }

    private async Task RewriteVoiceAsync(WhiteboardRepairOptions o, RepairProject p, int i, CancellationToken ct)
    {
        if (string.IsNullOrWhiteSpace(o.Narration)) throw new ArgumentException("Lời đọc không được để trống.");
        var narration = o.Narration.Trim();
        var vo = StepOptions<SceneTtsOptions>(p.Input, "voice");
        // Tên file mới mỗi lần: wav cũ có thể đang được nghe thử nên không ghi đè.
        var rel = Path.Combine("audio", $"scene_{i + 1:000}_{DateTime.Now:HHmmssfff}.wav");
        var path = await voice.SynthesizeAsync(new TtsRequest(narration, vo.VoiceId, Path.Combine(o.Dir, rel), vo.Language), vo.Speed, ct);
        var target = Path.Combine(o.Dir, rel);
        if (!string.Equals(Path.GetFullPath(path), Path.GetFullPath(target), StringComparison.OrdinalIgnoreCase)) File.Copy(path, target, overwrite: true);
        var seconds = WavFile.DescribeFile(target).Duration.TotalSeconds;
        if (seconds <= 0.05) throw new InvalidOperationException($"Cảnh {o.Index} không có âm thanh hợp lệ.");
        TryDelete(Path.Combine(o.Dir, p.Scenes[i].Audio));
        p.Scenes[i] = p.Scenes[i] with { Audio = rel, Duration = seconds };
        var scenes = p.Script.Scenes.ToList();
        scenes[i] = scenes[i] with { Narration = narration };
        p.Script = p.Script with { Scenes = scenes };
    }

    private async Task<StepOutput> RebuildAsync(StepContext c, WhiteboardRepairOptions o, RepairProject p, CancellationToken ct)
    {
        var state = new PipelineState();
        var ctx = new StepContext(c.JobId, o.Dir, p.Input, state, c.Progress);
        var script = Path.Combine(o.Dir, "script.json");
        var imagesFile = Path.Combine(o.Dir, "images.json");
        var audioFile = Path.Combine(o.Dir, "audio.json");
        await WhiteboardFiles.Write(script, p.Script, ct);
        await WhiteboardFiles.Write(imagesFile, p.Scenes.Select(s => Path.Combine(o.Dir, s.Image)).ToList(), ct);
        await WhiteboardFiles.Write(audioFile, p.Scenes.Select(s => new SceneAudio(Path.Combine(o.Dir, s.Audio), s.Duration)).ToList(), ct);
        state["scriptFile"] = script;
        state["imagesFile"] = imagesFile;
        state["audioFile"] = audioFile;

        await RunAsync(render, ctx, StepOptions<WhiteboardRenderStepOptions>(p.Input, "render"), ct);
        await RunAsync(finalize, ctx, StepOptions<WhiteboardFinalizeOptions>(p.Input, "finalize"), ct);
        if (Io.Flag(ctx, "introOutro")) await RunAsync(introOutro, ctx, StepOptions<IntroOutroOptions>(p.Input, "introOutro"), ct);

        // Không trả khoá "video": PipelineLibraryObserver sẽ ghi thêm một bản vào kho thành phẩm cho cùng file.
        var final = state["finalPath"];
        List<(string, string)> values = [("repairOp", "rebuild"), ("repairedVideo", final)];
        if (state.GetValueOrDefault("warnings") is { Length: > 0 } warnings) values.Add(("warnings", warnings));
        return Io.Out(values, final);
    }

    private static async Task RunAsync(IPipelineStep step, StepContext ctx, object options, CancellationToken ct)
    {
        foreach (var (k, v) in (await step.ExecuteAsync(ctx, options, ct)).Values) ctx.State[k] = v;
    }

    private static T StepOptions<T>(JsonObject input, string stepId) where T : class, new() =>
        (input["stepOptions"] as JsonObject)?[stepId] is JsonNode n ? n.Deserialize<T>(PipelineResult.Json) ?? new T() : new T();

    private static void TryDelete(string path)
    {
        try { File.Delete(path); }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
