using System.Text.Json.Nodes;
using SuperMOOO.Media.Ffmpeg;

namespace SuperMOOO.Media.MotionGraphics;

/// <summary>Một ô nhập của mẫu. Key: "var:id" (biến HyperFrames), "css:--tên" (biến CSS), "text:id" (chữ của phần tử).
/// Type: string | text | number | color | boolean | enum | font | image.</summary>
public sealed record MotionField(string Key, string Type, string Label, string Default, double? Min, double? Max, double? Step,
    IReadOnlyList<MotionOption> Options);

public sealed record MotionOption(string Value, string Label);

public sealed record MotionTemplate(string Id, string Title, string Description, string Category, int Width, int Height, double Duration,
    bool Transparent, string Page, string? Thumbnail, IReadOnlyList<MotionField> Fields)
{
    public string CategoryLabel => MotionGraphicsRenderer.CategoryLabels.GetValueOrDefault(Category, "Khác");
}

/// <summary>Values theo MotionField.Key; Duration null = thời lượng của mẫu. Preview: nửa độ phân giải, 15 fps, luôn MP4 nền tối.</summary>
public sealed record MotionRenderRequest(string TemplateId, IReadOnlyDictionary<string, string> Values, double? Duration, bool Transparent, bool Preview);

/// <summary>Render mẫu đồ hoạ động (HyperFrames, tools\hyperframes) thành video: trình duyệt headless chụp từng khung, ffmpeg nhận qua stdin.
/// Nền trong suốt → MOV ProRes 4444 (có alpha) để chèn làm lớp phủ; nền đặc → MP4 H.264 kèm tiếng câm để dùng như clip thường.</summary>
[Service]
public sealed class MotionGraphicsRenderer(IMotionBrowser browser, FfmpegRunner ffmpeg, AppPaths paths)
{
    public const double MaxDuration = 120;

    public static readonly IReadOnlyDictionary<string, string> CategoryLabels = new Dictionary<string, string>
    {
        ["title"] = "Tiêu đề / chữ", ["lower-third"] = "Tên & chức danh", ["transition"] = "Chuyển cảnh", ["data"] = "Biểu đồ & bản đồ",
        ["social"] = "Mạng xã hội & giao diện", ["code"] = "Code", ["gallery"] = "Băng chuyền ảnh", ["background"] = "Nền & hiệu ứng", ["other"] = "Khác",
    };

    private IReadOnlyList<MotionTemplate>? _catalog;

    public string Root => paths.Tool("hyperframes");
    public bool IsInstalled => File.Exists(Path.Combine(Root, "catalog.json")) && File.Exists(Path.Combine(Root, "runtime", "hyperframe.runtime.iife.js"));

    public async Task<IReadOnlyList<MotionTemplate>> CatalogAsync(CancellationToken ct = default)
    {
        if (_catalog is not null) return _catalog;
        if (!IsInstalled) throw new FileNotFoundException("Thiếu thư viện mẫu đồ hoạ động (tools\\hyperframes).");
        using var doc = JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(Root, "catalog.json"), ct));
        var titles = File.Exists(Path.Combine(Root, "titles.vi.json"))
            ? JsonSerializer.Deserialize<Dictionary<string, string>>(await File.ReadAllTextAsync(Path.Combine(Root, "titles.vi.json"), ct)) ?? []
            : [];
        var list = new List<MotionTemplate>();
        foreach (var b in doc.RootElement.GetProperty("blocks").EnumerateArray())
        {
            var id = b.GetProperty("id").GetString()!;
            var fields = new List<MotionField>();
            if (b.TryGetProperty("variables", out var vars))
                foreach (var v in vars.EnumerateArray())
                    if (Str(v, "id") is { Length: > 0 } vid && Str(v, "type") is { } type && FieldType(type) is { } kind)
                        fields.Add(new MotionField("var:" + vid, kind, Str(v, "label") ?? vid, Str(v, "default") ?? "", Num(v, "min"), Num(v, "max"), Num(v, "step"), Options(v)));
            if (b.TryGetProperty("css", out var css))
                foreach (var v in css.EnumerateArray())
                    if (Str(v, "key") is { Length: > 2 } key && FieldType(Str(v, "type") ?? "text") is { } kind)
                        fields.Add(new MotionField("css:" + key, kind, Str(v, "label") ?? key, Str(v, "default") ?? "", Num(v, "min"), Num(v, "max"), Num(v, "step"), Options(v)));
            if (b.TryGetProperty("texts", out var texts))
            {
                var n = 0;
                foreach (var v in texts.EnumerateArray())
                    if (Str(v, "id") is { Length: > 0 } tid)
                        fields.Add(new MotionField("text:" + tid, "text", $"Chữ {++n}", Str(v, "default") ?? "", null, null, null, []));
            }
            var thumb = Path.Combine(Root, "thumbs", id + ".jpg");
            list.Add(new MotionTemplate(id, titles.GetValueOrDefault(id) ?? Str(b, "title") ?? id, Str(b, "description") ?? "", Str(b, "category") ?? "other",
                b.GetProperty("width").GetInt32(), b.GetProperty("height").GetInt32(), b.GetProperty("duration").GetDouble(),
                b.TryGetProperty("transparent", out var t) && t.GetBoolean(), $"blocks/{id}/{id}.html", File.Exists(thumb) ? thumb : null, fields));
        }
        return _catalog = list;
    }

    public async Task RenderAsync(MotionRenderRequest request, string output, IProgress<ProgressInfo>? progress, CancellationToken ct)
    {
        var template = (await CatalogAsync(ct)).FirstOrDefault(t => t.Id == request.TemplateId)
            ?? throw new ArgumentException("Không có mẫu đồ hoạ: " + request.TemplateId);
        var duration = Math.Round(Math.Clamp(request.Duration ?? template.Duration, 0.5, MaxDuration), 3);
        var fps = request.Preview ? 15 : 30;
        var scale = request.Preview ? 0.5 : 1;
        var alphaFrames = request.Transparent || (request.Preview && template.Transparent);
        var movOut = request.Transparent && !request.Preview;
        if (!Path.GetExtension(output).Equals(movOut ? ".mov" : ".mp4", StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException(movOut ? "Đồ hoạ nền trong suốt phải xuất MOV." : "Đồ hoạ phải xuất MP4.");
        var (texts, css, files, json) = Inputs(template, request.Values);
        var page = new MotionPageRequest(Root, template.Page, template.Width, template.Height, scale, fps, alphaFrames, json, texts, css, files);
        var frames = (int)Math.Ceiling(duration * fps - 1e-6);
        var width = (int)Math.Round(template.Width * scale) / 2 * 2;
        var height = (int)Math.Round(template.Height * scale) / 2 * 2;
        var args = new List<string> { "-f", "image2pipe", "-framerate", fps.ToString(CultureInfo.InvariantCulture), "-c:v", alphaFrames ? "png" : "mjpeg", "-i", "pipe:0" };
        if (movOut)
            args.AddRange(["-vf", $"scale={width}:{height},format=yuva444p10le", "-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le", "-vendor", "apl0", "-an"]);
        else
        {
            // Mẫu trong suốt khi xem trước: đặt lên nền tối để chữ trắng vẫn thấy. Tiếng câm để clip ghép được như video thường.
            var graph = alphaFrames
                ? $"color=c=0x2b2f36:s={width}x{height}:r={fps}[bg];[0:v]scale={width}:{height},format=rgba[fg];[bg][fg]overlay=shortest=1,format=yuv420p[v]"
                : $"[0:v]scale={width}:{height}:in_range=pc:out_range=tv,format=yuv420p[v]";
            args.AddRange(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-filter_complex", graph, "-map", "[v]", "-map", "1:a:0"]);
            args.AddRange(EncoderProfile.X264.VideoArgs("veryfast", null, request.Preview ? 26 : 18));
            args.AddRange(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"]);
        }
        args.AddRange(["-r", fps.ToString(CultureInfo.InvariantCulture), "-t", Fmt.N(frames / (double)fps, 6)]);
        await ffmpeg.RunAsync(new FfmpegJob(args, output, TimeSpan.FromSeconds(duration), null, "Dựng đồ hoạ động",
            StdinWriter: async (stdin, token) =>
            {
                progress?.Report(new ProgressInfo(-1, "Mở mẫu đồ hoạ…"));
                await using var motion = await browser.OpenAsync(page, token);
                for (var i = 0; i < frames; i++)
                    await stdin.WriteAsync(await motion.CaptureAsync(i / (double)fps, token), token);
            }), progress, ct);
    }

    private static (Dictionary<string, string> Texts, Dictionary<string, string> Css, Dictionary<string, string> Files, string Json) Inputs(
        MotionTemplate template, IReadOnlyDictionary<string, string> values)
    {
        var texts = new Dictionary<string, string>();
        var css = new Dictionary<string, string>();
        var files = new Dictionary<string, string>();
        var vars = new JsonObject();
        foreach (var field in template.Fields)
        {
            if (!values.TryGetValue(field.Key, out var raw) || raw is null) continue;
            var value = raw.Trim();
            var name = field.Key[(field.Key.IndexOf(':') + 1)..];
            if (field.Key.StartsWith("text:", StringComparison.Ordinal)) { if (raw != field.Default) texts[name] = raw; continue; }
            if (value.Length == 0 || value == field.Default) continue;
            if (field.Type == "image")
            {
                if (!File.Exists(value)) throw new FileNotFoundException("Không tìm thấy ảnh: " + value);
                var key = $"img{files.Count}{Path.GetExtension(value).ToLowerInvariant()}";
                files[key] = Path.GetFullPath(value);
                value = "/__files/" + key;
            }
            JsonNode node = field.Type switch
            {
                "number" => JsonValue.Create(Clamp(field, double.Parse(value.Replace(',', '.'), CultureInfo.InvariantCulture))),
                "boolean" => JsonValue.Create(value.Equals("true", StringComparison.OrdinalIgnoreCase)),
                _ => JsonValue.Create(raw)!,
            };
            if (field.Key.StartsWith("css:", StringComparison.Ordinal)) css[name] = field.Type == "number" ? node.ToJsonString() : value;
            else vars[name] = node;
        }
        return (texts, css, files, vars.ToJsonString());
    }

    private static double Clamp(MotionField field, double value)
    {
        if (!double.IsFinite(value)) throw new FormatException($"\"{field.Label}\" phải là số.");
        return Math.Clamp(value, field.Min ?? double.MinValue, field.Max ?? double.MaxValue);
    }

    private static string? FieldType(string type) => type switch
    {
        "string" or "text" => "string",
        "number" => "number",
        "color" => "color",
        "boolean" or "toggle" => "boolean",
        "enum" or "select" or "variant" => "enum",
        "font" => "font",
        "image" => "image",
        _ => null,
    };

    private static string? Str(JsonElement e, string name) => e.TryGetProperty(name, out var v) ? v.ValueKind switch
    {
        JsonValueKind.String => v.GetString(),
        JsonValueKind.Number => v.GetRawText(),
        JsonValueKind.True => "true",
        JsonValueKind.False => "false",
        _ => null,
    } : null;

    private static double? Num(JsonElement e, string name) =>
        e.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.Number ? v.GetDouble() : null;

    private static IReadOnlyList<MotionOption> Options(JsonElement e) => e.TryGetProperty("options", out var o) && o.ValueKind == JsonValueKind.Array
        ? o.EnumerateArray().Select(x => x.ValueKind == JsonValueKind.Object
            ? new MotionOption(Str(x, "value") ?? "", Str(x, "label") ?? Str(x, "value") ?? "")
            : new MotionOption(x.ToString(), x.ToString())).Where(x => x.Value.Length > 0).ToArray()
        : [];
}
