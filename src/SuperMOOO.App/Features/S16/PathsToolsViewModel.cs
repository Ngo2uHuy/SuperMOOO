using System.Collections.ObjectModel;
using System.Globalization;
using System.IO;
using SuperMOOO.App.Controls;

namespace SuperMOOO.App.Features.S16;

public sealed partial class ToolRow(ToolKind kind, string label) : ObservableObject
{
    public ToolKind Kind => kind;
    public string Label => label;

    [ObservableProperty]
    public partial string? Path { get; set; }

    [ObservableProperty]
    public partial string Resolved { get; set; } = "";
}

/// <summary>Một nhóm dữ liệu cũ có thể chuyển sang thư mục làm việc.</summary>
public sealed partial class RelocationGroupRow(string group, string label, string source, string target) : ObservableObject
{
    public string Group => group;
    public string Label => label;
    public string Route => $"{source}  →  {target}";
    public string Source => source;
    public string Target => target;

    [ObservableProperty]
    public partial bool IsSelected { get; set; } = true;

    [ObservableProperty]
    public partial long? Bytes { get; set; }

    [ObservableProperty]
    public partial string Size { get; set; } = "đang đo…";
}

[Service(ServiceLifetime.Transient)]
public sealed partial class PathsToolsViewModel : ObservableObject
{
    private static readonly Dictionary<string, string> GroupLabels = new()
    {
        [WorkspaceLocation.Models] = "Model AI",
        [WorkspaceLocation.Worker] = "Worker Python + venv",
        [WorkspaceLocation.Data] = "Dữ liệu app (DB, cài đặt, giọng clone, cache, log, hồ sơ trình duyệt)",
        [WorkspaceLocation.Tools] = "Thư viện, công cụ (ffmpeg, yt-dlp, audio.cpp, llama.cpp, HyperFrames)",
        [WorkspaceLocation.Browser] = "Chromium của Playwright (chỉ chép: bản gốc dùng chung với chương trình khác)",
        [WorkspaceLocation.Output] = "Thành phẩm",
        [WorkspaceLocation.Download] = "File đã tải",
    };

    private readonly ISettingsStore _settings;
    private readonly IToolLocator _locator;
    private readonly AppPaths _paths;
    private readonly IDialogService _dialogs;

    public PathsToolsViewModel(ISettingsStore settings, IToolLocator locator, AppPaths paths, IDialogService dialogs)
    {
        _settings = settings;
        _locator = locator;
        _paths = paths;
        _dialogs = dialogs;
        DataRoot = paths.DataRoot;

        var tools = settings.Get<ToolsSettings>("tools");
        Tools =
        [
            new(ToolKind.Ffmpeg, "FFmpeg") { Path = tools.Ffmpeg },
            new(ToolKind.Ffprobe, "FFprobe") { Path = tools.Ffprobe },
            new(ToolKind.YtDlp, "yt-dlp") { Path = tools.YtDlp },
            new(ToolKind.NativeTtsServer, "audiocpp_server (TTS local)") { Path = tools.NativeTtsServer },
            new(ToolKind.Python, "python (AI worker)") { Path = tools.Python }
        ];
        OutputRoot = paths.Workspace is null ? settings.Get<PathsSettings>("paths").OutputRoot ?? AppPaths.DefaultOutputRoot : AppPaths.DefaultOutputRoot;
        WorkspaceTarget = WorkspaceLocation.ReadPlan()?.Root ?? paths.Workspace;
        RefreshPending();
        Refresh();
    }

    public string DataRoot { get; }
    public ObservableCollection<ToolRow> Tools { get; }
    public ObservableCollection<RelocationGroupRow> Groups { get; } = [];
    public string CurrentWorkspace => "Đang dùng: " + (_paths.Workspace ?? "chưa đặt (vị trí mặc định cũ)");
    public string LayoutHint => "Mọi thứ (model, thư viện, worker, dữ liệu, thành phẩm, file tải, file tạm) lưu trong một thư mục, app tự tạo bên trong: " + Layout;
    public bool OutputEditable => _paths.Workspace is null;
    public string OutputHint => _paths.Workspace is null ? "" : "Đang dùng thư mục làm việc: thành phẩm luôn lưu ở ThanhPham bên trong.";
    public string Layout => string.Join("   ", AppPaths.WorkspaceFolders.Select(f => f + "\\"));

    [ObservableProperty]
    public partial string? OutputRoot { get; set; }

    [ObservableProperty]
    public partial string? Status { get; set; }

    [ObservableProperty]
    public partial string? WorkspaceTarget { get; set; }

    [ObservableProperty]
    public partial bool KeepSource { get; set; }

    [ObservableProperty]
    public partial string? RelocationInfo { get; set; }

    [ObservableProperty]
    public partial string? PendingText { get; set; }

    [ObservableProperty]
    public partial bool HasPending { get; set; }

    [ObservableProperty]
    public partial bool HasGroups { get; set; }

    [RelayCommand]
    private async Task SaveAsync()
    {
        string? Value(ToolKind kind) => Tools.First(t => t.Kind == kind).Path is { } p && !string.IsNullOrWhiteSpace(p) ? p.Trim() : null;

        await _settings.SetAsync("tools", new ToolsSettings
        {
            Ffmpeg = Value(ToolKind.Ffmpeg),
            Ffprobe = Value(ToolKind.Ffprobe),
            YtDlp = Value(ToolKind.YtDlp),
            NativeTtsServer = Value(ToolKind.NativeTtsServer),
            Python = Value(ToolKind.Python)
        });
        if (_paths.Workspace is null)
            await _settings.SetAsync("paths", new PathsSettings { OutputRoot = string.IsNullOrWhiteSpace(OutputRoot) ? null : OutputRoot.Trim() });
        Refresh();
        Status = "Đã lưu.";
    }

    [RelayCommand]
    private void Refresh()
    {
        foreach (var tool in Tools)
            tool.Resolved = _locator.TryResolve(tool.Kind, out var path) ? path : "Chưa tìm thấy";
    }

    /// <summary>Liệt kê nhóm dữ liệu cũ sẽ chuyển (mặc định chọn hết) và đo dung lượng.</summary>
    [RelayCommand]
    private async Task PrepareWorkspaceAsync()
    {
        Groups.Clear();
        HasGroups = false;
        if (WorkspaceLocation.Validate(WorkspaceTarget ?? "", _paths) is { } error)
        {
            RelocationInfo = error;
            return;
        }
        var root = WorkspaceLocation.Normalize(WorkspaceTarget!.Trim());
        var plan = BuildPlan(root, GroupLabels.Keys.ToHashSet(), keepSource: false);
        foreach (var move in plan.Moves)
            Groups.Add(new RelocationGroupRow(move.Group, GroupLabels[move.Group], move.Source, move.Target));
        foreach (var row in Groups) row.PropertyChanged += (_, e) => { if (e.PropertyName == nameof(RelocationGroupRow.IsSelected)) UpdateInfo(root); };
        HasGroups = Groups.Count > 0;
        RelocationInfo = "Đang đo dung lượng…";

        foreach (var (row, move) in Groups.Zip(plan.Moves))
        {
            var bytes = await Task.Run(() => Measure(move.Source, move.Exclude));
            row.Bytes = bytes;
            row.Size = Gb(bytes);
        }
        UpdateInfo(root);
    }

    partial void OnKeepSourceChanged(bool value)
    {
        if (HasGroups && WorkspaceTarget is { } target) UpdateInfo(WorkspaceLocation.Normalize(target.Trim()));
    }

    private void UpdateInfo(string root)
    {
        var drive = Path.GetPathRoot(root)!;
        // Cùng ổ + xoá bản cũ thì đổi chỗ tức thì, không tốn thêm chỗ.
        var needed = Groups.Where(g => g.IsSelected && g.Bytes is not null
            && (KeepSource || g.Group == WorkspaceLocation.Browser || !string.Equals(Path.GetPathRoot(g.Source), drive, StringComparison.OrdinalIgnoreCase)))
            .Sum(g => g.Bytes!.Value);
        var free = Directory.Exists(drive) ? new DriveInfo(drive).AvailableFreeSpace : 0;
        RelocationInfo = $"Ổ {drive} còn trống {Gb(free)}; cần chép thêm khoảng {Gb(needed)}."
                         + (needed > free ? " KHÔNG ĐỦ CHỖ: bỏ chọn bớt nhóm hoặc chọn ổ khác." : "")
                         + " Nhóm không chọn: model/worker/dữ liệu app giữ chỗ cũ và app vẫn dùng ở đó; thành phẩm/file tải cũ để nguyên, file mới lưu vào thư mục mới.";
    }

    [RelayCommand]
    private async Task ScheduleRelocationAsync()
    {
        if (WorkspaceLocation.Validate(WorkspaceTarget ?? "", _paths) is { } error)
        {
            _dialogs.Error(error);
            return;
        }
        var root = WorkspaceLocation.Normalize(WorkspaceTarget!.Trim());
        var selected = Groups.Where(g => g.IsSelected).Select(g => g.Group).ToHashSet(StringComparer.OrdinalIgnoreCase);
        // Nhóm không có dữ liệu cũ (không hiện trong danh sách) coi như chuyển: dữ liệu mới vào thư mục làm việc.
        foreach (var group in GroupLabels.Keys.Where(k => Groups.All(g => g.Group != k))) selected.Add(group);
        var plan = BuildPlan(root, selected, KeepSource);
        var message = $"App sẽ dùng {root} và tạo bên trong: {Layout}.\n\n"
                      + (plan.Moves.Count == 0 ? "Không có dữ liệu cũ cần chuyển." : $"Chuyển {plan.Moves.Count} mục ({(KeepSource ? "giữ bản cũ" : "xoá bản cũ sau khi kiểm tra đủ")}).")
                      + "\n\nViệc chuyển chạy khi bạn thoát hẳn app (menu khay > Thoát) rồi mở lại; app tự tắt worker/TTS/llama khi thoát. Lỗi giữa chừng thì dữ liệu cũ giữ nguyên.";
        if (!await _dialogs.ConfirmAsync("Đổi thư mục làm việc", message, "Hẹn chuyển")) return;
        try { WorkspaceLocation.WritePlan(plan); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            _dialogs.Error("Không ghi được kế hoạch chuyển: " + e.Message);
            return;
        }
        RefreshPending();
        _dialogs.Info("Đã hẹn chuyển dữ liệu", "Thoát hẳn app rồi mở lại để chuyển sang " + root + ".");
    }

    [RelayCommand]
    private void CancelRelocation()
    {
        WorkspaceLocation.DeletePlan();
        RefreshPending();
    }

    private WorkspaceRelocationPlan BuildPlan(string root, IReadOnlySet<string> groups, bool keepSource) =>
        WorkspaceLocation.BuildPlan(_paths, root, _settings.Get<PathsSettings>("paths").OutputRoot,
            _settings.Get<DownloadSettings>("download").DownloadDir, groups, keepSource);

    private void RefreshPending()
    {
        var plan = WorkspaceLocation.ReadPlan();
        HasPending = plan is not null;
        PendingText = plan is not null
            ? $"Đã hẹn chuyển sang {plan.Root} ({plan.Moves.Count} mục): sẽ chạy khi bạn thoát hẳn app (menu khay > Thoát) rồi mở lại."
            : WorkspaceLocation.ReadLastResult() is { } last ? "Lần chuyển gần nhất: " + last : null;
    }

    private static long Measure(string root, IReadOnlyList<string> exclude)
    {
        long sum = 0;
        var options = new EnumerationOptions { RecurseSubdirectories = true, IgnoreInaccessible = true, AttributesToSkip = FileAttributes.ReparsePoint };
        try
        {
            foreach (var file in new DirectoryInfo(root).EnumerateFiles("*", options))
                if (!exclude.Any(e => WorkspaceLocation.IsSameOrInside(file.FullName, e)))
                    sum += file.Length;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        return sum;
    }

    private static string Gb(long bytes) => (bytes / 1024d / 1024 / 1024).ToString("0.0", CultureInfo.GetCultureInfo("vi-VN")) + " GB";
}
