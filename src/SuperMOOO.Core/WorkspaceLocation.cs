using System.Text.Json;

namespace SuperMOOO.Core;

/// <summary>Con trỏ tới thư mục làm việc. Keep: nhóm người dùng không chuyển, app tiếp tục dùng ở chỗ cũ.</summary>
public sealed class WorkspacePointer
{
    public string Root { get; set; } = "";
    public Dictionary<string, string> Keep { get; set; } = new(StringComparer.OrdinalIgnoreCase);
}

/// <summary>Chuyển từng mục con của Source sang Target (trừ Exclude). DeleteSource: xoá bản cũ sau khi đã kiểm tra đủ.</summary>
public sealed record WorkspaceMove(string Group, string Source, string Target, bool DeleteSource, IReadOnlyList<string> Exclude);

/// <summary>Kế hoạch chuyển dữ liệu, áp ở lần khởi động kế tiếp (trước khi mở DB) giống khôi phục sao lưu.</summary>
public sealed class WorkspaceRelocationPlan
{
    public string Root { get; set; } = "";
    public List<WorkspaceMove> Moves { get; set; } = [];
    public Dictionary<string, string> Keep { get; set; } = new(StringComparer.OrdinalIgnoreCase);
    public string OldDataRoot { get; set; } = "";
    public string NewDataRoot { get; set; } = "";
    public DateTimeOffset CreatedUtc { get; set; }
}

public static class WorkspaceLocation
{
    public const string Data = "Data";
    public const string Models = "Models";
    public const string Worker = "Worker";
    public const string Tools = "Tools";
    public const string Browser = "Browser";
    public const string Output = "Output";
    public const string Download = "Download";
    public const string MarkerFile = "supermooo.workspace";

    private static readonly JsonSerializerOptions Json = new() { WriteIndented = true };

    // Ngoài mọi thư mục dữ liệu (để biết DB ở đâu) và ngoài thư mục cài (Velopack thay khi cập nhật). Thư mục con riêng để
    // bộ gỡ cài không đọc nhầm thành biên nhận thành phần (*.json ở SuperMOOO.Setup).
    public static string Directory => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "SuperMOOO.Setup", "workspace");
    public static string PointerFile => Path.Combine(Directory, "workspace.json");
    public static string PendingFile => Path.Combine(Directory, "relocate-pending.json");
    public static string LastResultFile => Path.Combine(Directory, "relocate-last.txt");
    public static string LogFile => Path.Combine(Directory, "relocate.log");
    public static string DefaultPlaywrightDir => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ms-playwright");

    public static WorkspacePointer? ReadPointer()
    {
        try
        {
            if (!File.Exists(PointerFile)) return null;
            var pointer = JsonSerializer.Deserialize<WorkspacePointer>(File.ReadAllText(PointerFile));
            if (pointer is not { Root.Length: > 0 } || !Path.IsPathFullyQualified(pointer.Root)) return null;
            // JSON không giữ comparer của Dictionary.
            pointer.Keep = new(pointer.Keep ?? [], StringComparer.OrdinalIgnoreCase);
            return pointer;
        }
        // Con trỏ hỏng thì chạy bố cục cũ thay vì không mở được app.
        catch (Exception e) when (e is JsonException or IOException or UnauthorizedAccessException) { return null; }
    }

    public static void WritePointer(WorkspacePointer pointer) => WriteAtomic(PointerFile, JsonSerializer.Serialize(pointer, Json));

    public static WorkspaceRelocationPlan? ReadPlan()
    {
        try
        {
            if (!File.Exists(PendingFile) || JsonSerializer.Deserialize<WorkspaceRelocationPlan>(File.ReadAllText(PendingFile)) is not { } plan) return null;
            plan.Keep = new(plan.Keep ?? [], StringComparer.OrdinalIgnoreCase);
            return plan;
        }
        catch (Exception e) when (e is JsonException or IOException or UnauthorizedAccessException) { return null; }
    }

    public static void WritePlan(WorkspaceRelocationPlan plan) => WriteAtomic(PendingFile, JsonSerializer.Serialize(plan, Json));

    public static void DeletePlan()
    {
        if (File.Exists(PendingFile)) File.Delete(PendingFile);
    }

    public static string? ReadLastResult() => File.Exists(LastResultFile) ? File.ReadAllText(LastResultFile) : null;

    /// <summary>Đánh dấu thư mục làm việc để bộ gỡ cài nhận ra các thư mục con của app (không đụng ThanhPham/TaiVe).</summary>
    public static void WriteMarker(string root)
    {
        var marker = Path.Combine(root, MarkerFile);
        if (!File.Exists(marker)) File.WriteAllText(marker, "Thư mục làm việc của SuperMOOO. Đổi ở Cài đặt > Đường dẫn & công cụ.");
    }

    private static void WriteAtomic(string path, string content)
    {
        System.IO.Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path + ".partial", content);
        File.Move(path + ".partial", path, overwrite: true);
    }

    public static string Normalize(string path) => Path.TrimEndingDirectorySeparator(Path.GetFullPath(path));

    public static bool IsSameOrInside(string path, string parent)
    {
        var p = Normalize(path);
        var root = Normalize(parent);
        return p.Equals(root, StringComparison.OrdinalIgnoreCase)
               || p.StartsWith(root + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
    }

    /// <returns>Lý do không dùng được; null nếu hợp lệ.</returns>
    public static string? Validate(string root, AppPaths current)
    {
        if (string.IsNullOrWhiteSpace(root) || !Path.IsPathFullyQualified(root.Trim())) return "Chọn đường dẫn đầy đủ, ví dụ D:\\SuperData.";
        var full = Normalize(root.Trim());
        if (full.StartsWith(@"\\", StringComparison.Ordinal)) return "Không dùng thư mục mạng: model và cơ sở dữ liệu cần ổ trong máy.";
        if (string.Equals(Path.GetPathRoot(full)?.TrimEnd('\\'), full, StringComparison.OrdinalIgnoreCase)) return "Không chọn gốc ổ đĩa; hãy tạo một thư mục, ví dụ D:\\SuperData.";
        // audio.cpp/llama.cpp mở file bằng API ANSI: đường dẫn có dấu làm hỏng việc nạp model.
        if (full.Any(c => c > 127)) return "Đường dẫn chỉ dùng chữ không dấu (A–Z, số): một số runtime AI không mở được file có dấu.";
        if (full.Contains(' ')) return "Đường dẫn không chứa khoảng trắng để mọi công cụ con đọc được.";
        if (current.Workspace is { } now && Normalize(now).Equals(full, StringComparison.OrdinalIgnoreCase))
            return "App đang dùng đúng thư mục này.";

        foreach (var folder in new[] { Environment.SpecialFolder.Windows, Environment.SpecialFolder.ProgramFiles, Environment.SpecialFolder.ProgramFilesX86,
                     Environment.SpecialFolder.CommonApplicationData, Environment.SpecialFolder.System })
            if (Environment.GetFolderPath(folder) is { Length: > 0 } system && IsSameOrInside(full, system))
                return "Không dùng thư mục hệ thống (Windows, Program Files, ProgramData).";
        foreach (var folder in new[] { Environment.SpecialFolder.UserProfile, Environment.SpecialFolder.LocalApplicationData, Environment.SpecialFolder.ApplicationData,
                     Environment.SpecialFolder.Desktop, Environment.SpecialFolder.MyDocuments })
            if (Environment.GetFolderPath(folder) is { Length: > 0 } profile && Normalize(profile).Equals(full, StringComparison.OrdinalIgnoreCase))
                return "Không dùng thẳng thư mục hồ sơ người dùng; hãy tạo thư mục con riêng.";

        var install = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, ".."));
        foreach (var app in new[] { AppContext.BaseDirectory, current.AppRoot, install })
            if (IsSameOrInside(full, app)) return "Không đặt trong thư mục cài app (bị thay khi cập nhật/gỡ).";
        foreach (var old in new[] { current.DataRoot, current.Models, current.WorkerRoot, current.BundledToolsDir })
            if (IsSameOrInside(full, old)) return $"Không đặt bên trong dữ liệu cũ ({old}): sẽ chép đệ quy vào chính nó.";
        foreach (var (old, folder) in new[] { (current.DataRoot, AppPaths.DataFolder), (current.Models, AppPaths.ModelsFolder), (current.WorkerRoot, AppPaths.WorkerFolder) })
            if (AppPaths.WorkspaceFolders.Any(f => IsSameOrInside(old, Path.Combine(full, f)))
                && !Normalize(old).Equals(Path.Combine(full, folder), StringComparison.OrdinalIgnoreCase))
                return $"Dữ liệu cũ {old} nằm trong một thư mục con mà app sẽ tạo ở đây; chọn thư mục khác.";
        return null;
    }

    /// <param name="groups">Nhóm được chọn chuyển (hằng ở lớp này); nhóm Data/Models/Worker không chọn thì app vẫn dùng ở chỗ cũ.</param>
    /// <param name="downloadDir">Setting "download".DownloadDir: đặt tay thì giữ nguyên, không chuyển.</param>
    public static WorkspaceRelocationPlan BuildPlan(AppPaths current, string root, string? configuredOutputRoot, string? downloadDir,
        IReadOnlySet<string> groups, bool keepSource)
    {
        var full = Normalize(root);
        var plan = new WorkspaceRelocationPlan { Root = full, OldDataRoot = current.DataRoot, CreatedUtc = DateTimeOffset.UtcNow };
        string Target(string folder) => Path.Combine(full, folder);

        void Add(string group, string source, string target, bool deletable, params string[] exclude)
        {
            if (!groups.Contains(group) || !System.IO.Directory.Exists(source) || Normalize(source).Equals(Normalize(target), StringComparison.OrdinalIgnoreCase)) return;
            plan.Moves.Add(new WorkspaceMove(group, Normalize(source), target, deletable && !keepSource,
                [.. exclude.Where(e => !string.IsNullOrEmpty(e)).Select(Normalize)]));
        }

        void KeepIfNotMoved(string group, string path)
        {
            if (!groups.Contains(group)) plan.Keep[group] = Normalize(path);
        }

        // Models/Worker trước Data: bố cục cũ đặt chúng trong DataRoot.
        Add(Models, current.Models, Target(AppPaths.ModelsFolder), true);
        KeepIfNotMoved(Models, current.Models);
        Add(Worker, current.WorkerRoot, Target(AppPaths.WorkerFolder), true);
        KeepIfNotMoved(Worker, current.WorkerRoot);
        Add(Data, current.DataRoot, Target(AppPaths.DataFolder), true, current.Models, current.WorkerRoot);
        KeepIfNotMoved(Data, current.DataRoot);
        plan.NewDataRoot = groups.Contains(Data) ? Target(AppPaths.DataFolder) : current.DataRoot;

        var tools = current.ToolRoots.FirstOrDefault(System.IO.Directory.Exists);
        // tools\ của repo khi chạy dev không bao giờ bị xoá.
        if (tools is not null) Add(Tools, tools, Target(AppPaths.ToolsFolder), !(current.IsDevCheckout && IsSameOrInside(tools, current.AppRoot)));
        // ms-playwright mặc định dùng chung với mọi chương trình Playwright khác trên máy: chỉ chép.
        var browsers = Environment.GetEnvironmentVariable("PLAYWRIGHT_BROWSERS_PATH") is { Length: > 1 } custom ? custom : DefaultPlaywrightDir;
        Add(Browser, browsers, Path.Combine(Target(AppPaths.ToolsFolder), "ms-playwright"),
            !IsSameOrInside(browsers, DefaultPlaywrightDir) && current.Workspace is { } ws && IsSameOrInside(browsers, ws));

        var output = AppPaths.OutputRootFor(configuredOutputRoot);
        var download = AppPaths.DownloadRootFor(configuredOutputRoot);
        Add(Output, output, Target(AppPaths.OutputFolder), true, download);
        if (string.IsNullOrWhiteSpace(downloadDir)) Add(Download, download, Target(AppPaths.DownloadFolder), true);
        return plan;
    }
}
