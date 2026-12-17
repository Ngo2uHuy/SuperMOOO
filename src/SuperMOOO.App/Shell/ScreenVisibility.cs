namespace SuperMOOO.App.Shell;

public sealed class ScreenVisibilitySettings
{
    public List<string> Hidden { get; set; } = [];
}

/// <summary>Màn người dùng tắt ở Cài đặt: ẩn khỏi thanh điều hướng, mục hay dùng và ô tìm.</summary>
[Service]
public sealed class ScreenVisibility
{
    private const string Section = "ui.screens";
    // Tổng quan là màn mở đầu, Cài đặt là nơi bật lại các màn nên không cho tắt.
    private static readonly string[] Locked = ["S00", "S16"];

    private readonly ISettingsStore _settings;
    private HashSet<string> _hidden;

    public ScreenVisibility(ISettingsStore settings)
    {
        _settings = settings;
        _hidden = new HashSet<string>(settings.Get<ScreenVisibilitySettings>(Section).Hidden ?? [], StringComparer.OrdinalIgnoreCase);
        _hidden.ExceptWith(Locked);
    }

    public event EventHandler? Changed;

    public static bool IsLocked(string id) => Locked.Contains(id, StringComparer.OrdinalIgnoreCase);

    public bool IsVisible(string id) => !_hidden.Contains(id);

    public async Task SetVisibleAsync(string id, bool visible)
    {
        if (IsLocked(id) || IsVisible(id) == visible) return;
        var next = new HashSet<string>(_hidden, StringComparer.OrdinalIgnoreCase);
        if (visible) next.Remove(id); else next.Add(id);
        await _settings.SetAsync(Section, new ScreenVisibilitySettings { Hidden = [.. next.Order()] });
        _hidden = next;
        Changed?.Invoke(this, EventArgs.Empty);
    }
}
