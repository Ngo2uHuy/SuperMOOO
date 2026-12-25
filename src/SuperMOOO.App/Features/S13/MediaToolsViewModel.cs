using System.ComponentModel.DataAnnotations;
using System.IO;
using System.Text.Json;
using System.Text.Json.Nodes;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Core.Operations;
using SuperMOOO.Infrastructure.Operations;
using SuperMOOO.Infrastructure.Shell;
using System.Windows.Media.Imaging;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Media.Quality;

namespace SuperMOOO.App.Features.S13;

public sealed class MediaToolsUiSettings
{
    /// <summary>JSON request chạy gần nhất theo khoá công cụ.</summary>
    public Dictionary<string, string> LastRequests { get; set; } = [];
}

/// <summary>S13: danh sách operation nhóm Media + form động; chạy trực tiếp qua OperationInvoker với tiến độ và huỷ.</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class MediaToolsViewModel : ObservableObject, IExitGuard
{
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,   // giữ nguyên tiếng Việt, không đổi thành mã 
        Converters = { new System.Text.Json.Serialization.JsonStringEnumConverter() }
    };

    private readonly OperationInvoker _invoker;
    private readonly IDialogService _dialogs;
    private readonly ShellService _shell;
    private readonly IRuntimeResources _resources;
    private readonly ISettingsStore _settings;
    private CancellationTokenSource? _cts;

    public string? ExitWarning => IsRunning ? "Công cụ media (S13) đang chạy và sẽ bị dừng." : null;

    /// <summary>Request chạy gần nhất của công cụ, dựng lại từ JSON đã lưu (null nếu chưa có hoặc không còn khớp cấu trúc).</summary>
    public object? LastRequest(OperationDescriptor tool)
    {
        if (!_settings.Get<MediaToolsUiSettings>("ui.s13").LastRequests.TryGetValue(tool.Key, out var json)) return null;
        try { return JsonSerializer.Deserialize(json, tool.RequestType, Json); }
        catch (JsonException) { return null; }
    }

    private void RememberRequest(OperationDescriptor tool, object request)
    {
        var s = _settings.Get<MediaToolsUiSettings>("ui.s13");
        s.LastRequests = new Dictionary<string, string>(s.LastRequests) { [tool.Key] = JsonSerializer.Serialize(request, tool.RequestType, Json) };
        _ = _settings.SetAsync("ui.s13", s);
    }

    public MediaToolsViewModel(OperationRegistry registry, OperationInvoker invoker, IDialogService dialogs, ShellService shell, IRuntimeResources resources,
        ISettingsStore settings)
    {
        _settings = settings;
        ExportPicker = ExportTargetPickerModel.Bound(settings, "ui.s13.export");
        _invoker = invoker;
        _resources = resources;
        _dialogs = dialogs;
        _shell = shell;
        Operations = registry.All.Where(d => d.Group == OperationGroup.Media).ToList();
        Selected = Operations.FirstOrDefault();
    }

    public IReadOnlyList<OperationDescriptor> Operations { get; }

    /// <summary>"Xuất cho" của các công cụ xuất video theo khung (đổi sang MP4, nén, nối, gắn phụ đề); thao tác copy luồng không dùng.</summary>
    public ExportTargetPickerModel ExportPicker { get; }

    public bool SupportsExport => Selected?.RequestType.IsAssignableTo(typeof(SuperMOOO.Media.Tools.IExportableRequest)) == true;

    partial void OnSelectedChanged(OperationDescriptor? value) => OnPropertyChanged(nameof(SupportsExport));

    private JsonObject WithExport(JsonObject body)
    {
        if (SupportsExport && ExportPicker.Export is { } export) body["export"] = JsonSerializer.SerializeToNode(export, Json);
        return body;
    }

    [ObservableProperty]
    public partial OperationDescriptor? Selected { get; set; }

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(CancelCommand))]
    public partial bool IsRunning { get; set; }

    [ObservableProperty]
    public partial double Progress { get; set; }

    [ObservableProperty]
    public partial string Status { get; set; } = "Chọn công cụ, nhập thông số rồi bấm Chạy.";

    [ObservableProperty]
    public partial string ResultText { get; set; } = "";

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(OpenFileCommand), nameof(OpenFolderCommand))]
    public partial string? OutputPath { get; set; }

    /// <summary>Kết quả "Kiểm tra thành phẩm": các mục (mức + mốc + mô tả) và khung ảnh nhỏ; rỗng với công cụ khác.</summary>
    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(HasQa))]
    public partial IReadOnlyList<QaRow> QaItems { get; set; } = [];

    [ObservableProperty]
    public partial IReadOnlyList<BitmapSource> QaFrames { get; set; } = [];

    public bool HasQa => QaItems.Count > 0;

    private async Task ShowQaAsync(JsonNode? result)
    {
        if (result?["items"] is not JsonArray items) return;
        QaItems = [.. items.OfType<JsonObject>().Select(i => new QaRow((string?)i["level"] ?? "",
            (i["at"] is JsonValue at && at.TryGetValue<double>(out var s) ? OutputQualityChecker.Clock(s) + " · " : "") + (string?)i["message"]))];
        var frames = new List<BitmapSource>();
        foreach (var path in (result["frames"] as JsonArray ?? []).Select(f => (string?)f).OfType<string>())
            if (await FrameImageLoader.LoadAsync(path, 320) is { } image) frames.Add(image);
        QaFrames = frames;
        ResultText = $"{(string?)result["message"]}{Environment.NewLine}Báo cáo: {(string?)result["report"]}";
    }

    /// <summary>Nhiều tệp nguồn: chạy cùng thiết lập cho từng tệp, song song theo số lượt media của máy; lỗi tệp nào ghi riêng tệp đó.</summary>
    public async Task RunAsync(IReadOnlyList<object> requests)
    {
        if (requests.Count == 1) { await RunAsync(requests[0]); return; }
        if (Selected is not { } tool || requests.Count == 0 || IsRunning) return;

        RememberRequest(tool, requests[0]);
        _cts = new CancellationTokenSource();
        var ct = _cts.Token;
        IsRunning = true;
        Progress = 0;
        OutputPath = null;
        ResultText = "";
        QaItems = [];
        QaFrames = [];
        var total = requests.Count;
        var done = 0;
        var outputs = new List<string>();
        var errors = new List<string>();
        Status = $"Đang chạy hàng loạt: {tool.Label} (0/{total})…";
        _dialogs.Info("Đã bắt đầu hàng loạt", $"{tool.Label}: {total} tệp");
        // Mỗi lệnh ffmpeg còn tự xin lượt media nên số luồng ở đây chỉ cần đủ để lấp đầy các lượt đó.
        using var gate = new SemaphoreSlim(Math.Clamp(_resources.Plan.MediaParallel + 1, 2, 8));
        try
        {
            using var owner = JobOwner.Begin(JobOwner.Screen("S13"));
            var tasks = requests.Select(async request =>
            {
                await gate.WaitAsync(ct);
                var name = Path.GetFileName(SourceOf(request));
                try
                {
                    var body = WithExport(JsonSerializer.SerializeToNode(request, tool.RequestType, Json) as JsonObject ?? []);
                    var result = await _invoker.InvokeAsync(tool.Key, body, null, ct);
                    if (result is JsonObject o && o["path"] is JsonValue v && v.TryGetValue<string>(out var path))
                        lock (outputs) outputs.Add(path);
                }
                catch (Exception ex) when (ex is not OperationCanceledException)
                {
                    lock (errors) errors.Add($"{name}: {Unwrap(ex).Message}");
                }
                finally
                {
                    gate.Release();
                    // Phần sau await quay về UI thread (async lambda bắt đầu từ UI) nên cập nhật trực tiếp được.
                    var n = Interlocked.Increment(ref done);
                    Progress = n * 100.0 / total;
                    Status = $"Đang chạy hàng loạt: {tool.Label} ({n}/{total})…";
                }
            }).ToList();
            await Task.WhenAll(tasks);
        }
        catch (OperationCanceledException)
        {
            Status = $"Đã huỷ ({done}/{total} tệp đã xử lý).";
        }
        finally
        {
            IsRunning = false;
            _cts.Dispose();
            _cts = null;
        }

        OutputPath = outputs.LastOrDefault();
        ResultText = string.Join(Environment.NewLine, outputs.Concat(errors.Select(e => "Lỗi " + e)));
        if (ct.IsCancellationRequested) return;
        Status = errors.Count == 0 ? $"Xong {outputs.Count}/{total} tệp." : $"Xong {total - errors.Count}/{total} tệp, {errors.Count} lỗi.";
        if (errors.Count == 0) _dialogs.Info("Hoàn tất hàng loạt", Status);
        else _dialogs.Error($"{Status}{Environment.NewLine}{string.Join(Environment.NewLine, errors.Take(10))}");
    }

    private static string SourceOf(object request) =>
        request.GetType().GetProperties().FirstOrDefault(p => p.PropertyType == typeof(string) && p.Name is "InputPath" or "VideoPath")?.GetValue(request) as string ?? "";

    /// <summary>Chạy operation đang chọn với request đã dựng từ form (null nếu form chưa hợp lệ).</summary>
    public async Task RunAsync(object? request)
    {
        if (Selected is null || request is null || IsRunning) return;

        RememberRequest(Selected, request);
        _cts = new CancellationTokenSource();
        IsRunning = true;
        Progress = 0;
        OutputPath = null;
        ResultText = "";
        QaItems = [];
        QaFrames = [];
        Status = $"Đang chạy: {Selected.Label}…";
        _dialogs.Info("Đã bắt đầu", Selected.Label);
        try
        {
            using var owner = JobOwner.Begin(JobOwner.Screen("S13"));   // công cụ xếp job (Cắt Shorts) hiện ở khung Tác vụ của màn này
            var body = WithExport(JsonSerializer.SerializeToNode(request, Selected.RequestType, Json) as JsonObject ?? []);
            var progress = new Progress<ProgressInfo>(p =>
            {
                if (p.Fraction >= 0) Progress = p.Fraction * 100;
                if (!string.IsNullOrEmpty(p.Message)) Status = p.Message;
            });
            var result = await _invoker.InvokeAsync(Selected.Key, body, progress, _cts.Token);
            ResultText = result?.ToJsonString(Json) ?? "";
            OutputPath = result is JsonObject o && o["path"] is JsonValue v && v.TryGetValue<string>(out var path) ? path : null;
            await ShowQaAsync(result);
            var queued = result is JsonObject { } q && q["jobId"] is not null;
            Progress = queued ? 0 : 100;
            Status = (result as JsonObject)?["message"]?.ToString() ?? "Xong.";
            _dialogs.Info(queued ? "Đã đưa vào hàng đợi" : "Hoàn tất", OutputPath is null ? Status : "Đã xong; bấm Mở file hoặc Mở thư mục ở khung Kết quả.");
        }
        catch (OperationCanceledException)
        {
            Status = "Đã huỷ.";
        }
        catch (Exception ex) when (Unwrap(ex) is ValidationException or ArgumentException or IOException or MediaProbeException
                                       or FfmpegException or InvalidOperationException)
        {
            // OperationInvoker gọi handler bằng reflection nên lỗi đồng bộ có thể bị bọc trong TargetInvocationException.
            var message = Unwrap(ex).Message;
            Status = "Lỗi: " + message;
            _dialogs.Error(message);
        }
        finally
        {
            IsRunning = false;
            _cts.Dispose();
            _cts = null;
        }
    }

    [RelayCommand(CanExecute = nameof(IsRunning))]
    private void Cancel() => _cts?.Cancel();

    [RelayCommand(CanExecute = nameof(HasOutput))]
    private void OpenFile()
    {
        if (OutputPath is not null) Guard(() => _shell.OpenFile(OutputPath));
    }

    [RelayCommand(CanExecute = nameof(HasOutput))]
    private void OpenFolder()
    {
        if (OutputPath is not null) Guard(() => _shell.RevealFile(OutputPath));
    }

    private static Exception Unwrap(Exception ex) => ex is System.Reflection.TargetInvocationException { InnerException: { } inner } ? inner : ex;

    private bool HasOutput() => !string.IsNullOrEmpty(OutputPath);

    private void Guard(Action action)
    {
        try { action(); }
        catch (IOException ex) { _dialogs.Error(ex.Message); }
    }
}

/// <param name="Level">Lỗi / Cảnh báo / OK.</param>
public sealed record QaRow(string Level, string Text);
