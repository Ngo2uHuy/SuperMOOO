namespace SuperMOOO.Core;

/// <summary>Chromium do Playwright tải (ms-playwright\chromium-&lt;revision&gt;), dùng cho mọi cửa sổ trình duyệt của app thay Edge.</summary>
public static class ChromiumLocator
{
    public static string? Find()
    {
        var root = Environment.GetEnvironmentVariable("PLAYWRIGHT_BROWSERS_PATH") is { Length: > 1 } custom
            ? custom
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ms-playwright");
        if (!Directory.Exists(root)) return null;
        // Revision mới nhất thường là bản khớp driver Playwright đang dùng.
        return Directory.GetDirectories(root, "chromium-*")
            .Select(d => (Dir: d, Rev: int.TryParse(Path.GetFileName(d)["chromium-".Length..], out var r) ? r : -1))
            .OrderByDescending(x => x.Rev)
            .Select(x => Path.Combine(x.Dir, "chrome-win64", "chrome.exe"))
            .FirstOrDefault(File.Exists);
    }
}
