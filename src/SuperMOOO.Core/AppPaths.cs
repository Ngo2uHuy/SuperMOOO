namespace SuperMOOO.Core;

public sealed class AppPaths
{
    // Tên thư mục con của thư mục làm việc: không dấu, không khoảng trắng để mọi tool con (audio.cpp, llama.cpp, python, ffmpeg) đọc được.
    public const string OutputFolder = "ThanhPham";
    public const string DownloadFolder = "TaiVe";
    public const string ModelsFolder = "Models";
    public const string ToolsFolder = "Tools";
    public const string WorkerFolder = "Worker";
    public const string DataFolder = "Data";
    public const string TempFolder = "Temp";
    public static readonly string[] WorkspaceFolders = [OutputFolder, DownloadFolder, ModelsFolder, ToolsFolder, WorkerFolder, DataFolder, TempFolder];

    // Static vì nhiều chỗ chỉ có setting "paths" (không tiêm AppPaths) vẫn cần biết thư mục xuất mặc định.
    private static volatile string? s_workspace;

    private AppPaths(string dataRoot, string appRoot, string? workspace, string models, string workerRoot)
    {
        DataRoot = dataRoot;
        AppRoot = appRoot;
        Workspace = workspace;
        Models = models;
        WorkerRoot = workerRoot;
    }

    /// <summary>Thư mục làm việc người dùng chọn ở Cài đặt; null = bố cục cũ (DataRoot riêng, tools cạnh exe, thư mục xuất riêng).</summary>
    public string? Workspace { get; }
    public string DataRoot { get; }
    public string AppRoot { get; }
    public string Models { get; }
    public string WorkerRoot { get; }
    /// <summary>tools\ đi kèm bản cài (hoặc repo khi chạy dev).</summary>
    public string BundledToolsDir => Path.Combine(AppRoot, "tools");
    public string Database => Path.Combine(DataRoot, "aivs.db");
    public string Logs => Path.Combine(DataRoot, "logs");
    public string Cache => Path.Combine(DataRoot, "cache");
    public string Voices => Path.Combine(DataRoot, "voices");
    public string WorkerVenv => Path.Combine(WorkerRoot, "venv");
    public string Pipelines => Path.Combine(DataRoot, "pipelines");
    public string Legacy => Path.Combine(DataRoot, "legacy");
    public string Backups => Path.Combine(DataRoot, "backups");
    public string RestorePending => Path.Combine(DataRoot, "restore-pending");
    public string? Temp => Workspace is null ? null : Path.Combine(Workspace, TempFolder);

    /// <summary>Thứ tự tìm tool: &lt;thư mục làm việc&gt;\Tools rồi tools\ của bản cài.</summary>
    public IReadOnlyList<string> ToolRoots => Workspace is null ? [BundledToolsDir] : [Path.Combine(Workspace, ToolsFolder), BundledToolsDir];

    /// <summary>File/thư mục trong tools: lấy bản có thật đầu tiên theo <see cref="ToolRoots"/>; không có thì trả đường dẫn trong tools\ của bản cài.</summary>
    public string Tool(params string[] parts)
    {
        foreach (var root in ToolRoots)
        {
            var candidate = Path.Combine([root, .. parts]);
            if (File.Exists(candidate) || Directory.Exists(candidate)) return candidate;
        }
        return Path.Combine([BundledToolsDir, .. parts]);
    }

    public static string DefaultDataRoot =>
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "SuperMOOO.Data");

    public static string DefaultOutputRoot =>
        s_workspace is { } workspace ? Path.Combine(workspace, OutputFolder)
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyVideos), "SuperMOOO");

    /// <summary>Thư mục xuất: có thư mục làm việc thì luôn là &lt;gốc&gt;\ThanhPham (bỏ qua setting cũ), không thì setting "paths" hoặc mặc định.</summary>
    public static string OutputRootFor(string? configured) =>
        s_workspace is null && !string.IsNullOrWhiteSpace(configured) ? configured.Trim() : DefaultOutputRoot;

    /// <summary>Thư mục tải mặc định (khi setting "download" để trống).</summary>
    public static string DownloadRootFor(string? configuredOutputRoot) =>
        s_workspace is { } workspace ? Path.Combine(workspace, DownloadFolder) : Path.Combine(OutputRootFor(configuredOutputRoot), "download");

    /// <param name="dataRoot">Paths:DataRoot đặt tay (appsettings/biến môi trường/smoke): dùng bố cục cũ, bỏ qua thư mục làm việc.</param>
    public static AppPaths Create(string? dataRoot = null, string? appRoot = null)
    {
        var app = appRoot ?? ResolveAppRoot(AppContext.BaseDirectory);
        if (string.IsNullOrWhiteSpace(dataRoot) && WorkspaceLocation.ReadPointer() is { } pointer)
        {
            var root = Path.GetFullPath(pointer.Root);
            string Kept(string group, string fallback) =>
                pointer.Keep.TryGetValue(group, out var kept) && !string.IsNullOrWhiteSpace(kept) ? Path.GetFullPath(kept) : fallback;
            s_workspace = root;
            return new AppPaths(Kept(WorkspaceLocation.Data, Path.Combine(root, DataFolder)), app, root,
                Kept(WorkspaceLocation.Models, Path.Combine(root, ModelsFolder)), Kept(WorkspaceLocation.Worker, Path.Combine(root, WorkerFolder)));
        }

        s_workspace = null;
        var data = Path.GetFullPath(string.IsNullOrWhiteSpace(dataRoot) ? ResolveDefaultDataRoot() : dataRoot);
        return new AppPaths(data, app, null, Path.Combine(data, "models"), Path.Combine(data, "worker"));
    }

    // Chạy từ bin (dotnet run / F5) không có tools\ và ai_worker\ như bản đóng gói: dùng thư mục gốc repo chứa SuperMOOO.slnx.
    private static string ResolveAppRoot(string baseDirectory)
    {
        if (Directory.Exists(Path.Combine(baseDirectory, "tools"))) return baseDirectory;
        for (var dir = new DirectoryInfo(baseDirectory); dir is not null; dir = dir.Parent)
            if (File.Exists(Path.Combine(dir.FullName, "SuperMOOO.slnx"))) return dir.FullName;
        return baseDirectory;
    }

    /// <summary>Chạy từ repo (dev): tools\ là của repo, chuyển dữ liệu không bao giờ xoá.</summary>
    public bool IsDevCheckout => File.Exists(Path.Combine(AppRoot, "SuperMOOO.slnx"));

    private static string ResolveDefaultDataRoot()
    {
        var legacy = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "AIVideoStudio.Data");
        if (Directory.Exists(DefaultDataRoot) || !Directory.Exists(legacy)) return DefaultDataRoot;
        // App trước đây tên AIVideoStudio: chuyển cả thư mục (cùng ổ nên tức thì) để giữ model, giọng, cài đặt.
        try { Directory.Move(legacy, DefaultDataRoot); return DefaultDataRoot; }
        // Tiến trình cũ còn giữ file thì dùng tạm thư mục cũ, lần chạy sau chuyển lại.
        catch (IOException) { return legacy; }
        catch (UnauthorizedAccessException) { return legacy; }
    }

    public string CacheDir(string name) => Path.Combine(Cache, name);

    /// <summary>
    /// Biến môi trường của chính tiến trình app (tiến trình con thừa hưởng): file tạm, cache HuggingFace/torch/pip, trình duyệt Playwright
    /// nằm trong thư mục làm việc thay vì rơi ra ổ C. Chỉ áp khi có thư mục làm việc để máy dùng bố cục cũ không đổi hành vi.
    /// </summary>
    public void ApplyProcessEnvironment()
    {
        if (Workspace is null) return;
        var temp = Temp!;
        var cache = Path.Combine(WorkerRoot, "cache");
        Directory.CreateDirectory(temp);
        // Path.GetTempPath() đọc TMP trước: mọi file tạm aivs-* của app và của ffmpeg/python/Chromium con vào <gốc>\Temp.
        Environment.SetEnvironmentVariable("TMP", temp);
        Environment.SetEnvironmentVariable("TEMP", temp);
        Environment.SetEnvironmentVariable("HF_HOME", Path.Combine(WorkerRoot, "huggingface"));
        Environment.SetEnvironmentVariable("TORCH_HOME", Path.Combine(cache, "torch"));
        Environment.SetEnvironmentVariable("XDG_CACHE_HOME", cache);
        Environment.SetEnvironmentVariable("PIP_CACHE_DIR", Path.Combine(cache, "pip"));
        // Chromium Playwright đã tải ở chỗ cũ (%LOCALAPPDATA%\ms-playwright) mà chưa chép sang thì dùng tiếp, tránh tải lại.
        var browsers = Path.Combine(Workspace, ToolsFolder, "ms-playwright");
        if (string.IsNullOrEmpty(Environment.GetEnvironmentVariable("PLAYWRIGHT_BROWSERS_PATH"))
            && (Directory.Exists(browsers) || !Directory.Exists(WorkspaceLocation.DefaultPlaywrightDir)))
            Environment.SetEnvironmentVariable("PLAYWRIGHT_BROWSERS_PATH", browsers);
    }

    public void EnsureCreated()
    {
        foreach (var dir in new[] { DataRoot, Logs, CacheDir("tts"), CacheDir("preview"), CacheDir("frames"), CacheDir("dl-tmp"),
                     Voices, Path.Combine(Models, "asr"), Path.Combine(Models, "native_tts"), Path.Combine(Models, "denoise"),
                     Path.Combine(Models, "rvc"), Pipelines, Legacy })
            Directory.CreateDirectory(dir);
        if (Workspace is null) return;
        foreach (var folder in WorkspaceFolders) Directory.CreateDirectory(Path.Combine(Workspace, folder));
        WorkspaceLocation.WriteMarker(Workspace);
    }
}
