using SuperMOOO.Workflows.Prompts;

namespace SuperMOOO.App.Features.S16;

[Service(ServiceLifetime.Transient)]
public sealed partial class ScriptPromptsViewModel : ObservableObject
{
    private readonly ISettingsStore _settings;

    public ScriptPromptsViewModel(ISettingsStore settings)
    {
        _settings = settings;
        var s = settings.Get<ScriptPromptSettings>(ScriptPrompts.Section);
        Shorts = Show(ScriptPromptKind.Shorts, s);
        Review = Show(ScriptPromptKind.Review, s);
        Talkshow = Show(ScriptPromptKind.Talkshow, s);
        Whiteboard = Show(ScriptPromptKind.Whiteboard, s);
    }

    public string ShortsHelp { get; } = ScriptPromptTemplates.PlaceholderHelp(ScriptPromptKind.Shorts);
    public string ReviewHelp { get; } = ScriptPromptTemplates.PlaceholderHelp(ScriptPromptKind.Review);
    public string TalkshowHelp { get; } = ScriptPromptTemplates.PlaceholderHelp(ScriptPromptKind.Talkshow);
    public string WhiteboardHelp { get; } = ScriptPromptTemplates.PlaceholderHelp(ScriptPromptKind.Whiteboard);

    [ObservableProperty]
    public partial string Shorts { get; set; } = "";

    [ObservableProperty]
    public partial string Review { get; set; } = "";

    [ObservableProperty]
    public partial string Talkshow { get; set; } = "";

    [ObservableProperty]
    public partial string Whiteboard { get; set; } = "";

    [ObservableProperty]
    public partial string? Status { get; set; }

    // Ô hiện mẫu mặc định khi chưa có mẫu riêng để người dùng sửa từ đó.
    private static string Show(ScriptPromptKind kind, ScriptPromptSettings s) =>
        string.IsNullOrWhiteSpace(s.Get(kind)) ? ScriptPromptTemplates.Default(kind) : s.Get(kind);

    private string Text(ScriptPromptKind kind) => kind switch
    {
        ScriptPromptKind.Shorts => Shorts,
        ScriptPromptKind.Review => Review,
        ScriptPromptKind.Talkshow => Talkshow,
        _ => Whiteboard
    };

    [RelayCommand]
    private async Task SaveAsync()
    {
        var s = _settings.Get<ScriptPromptSettings>(ScriptPrompts.Section);
        var warnings = new List<string>();
        foreach (var kind in Enum.GetValues<ScriptPromptKind>())
        {
            var text = Text(kind).Trim();
            // Trống hoặc trùng mặc định thì không lưu override, để bản cập nhật app sau này đổi được mặc định.
            var custom = text.Length == 0 || text == ScriptPromptTemplates.Default(kind).Trim() ? "" : text;
            s.Set(kind, custom);
            if (custom.Length > 0 && ScriptPromptTemplates.Missing(kind, custom) is { Count: > 0 } missing)
                warnings.Add($"{KindName(kind)} thiếu {string.Join(", ", missing)} (sẽ tự nối thêm khi chạy)");
        }

        await _settings.SetAsync(ScriptPrompts.Section, s);
        Status = warnings.Count == 0 ? "Đã lưu." : "Đã lưu. " + string.Join("; ", warnings) + ".";
    }

    [RelayCommand]
    private void Reset(string kind)
    {
        var k = Enum.Parse<ScriptPromptKind>(kind);
        var text = ScriptPromptTemplates.Default(k);
        switch (k)
        {
            case ScriptPromptKind.Shorts: Shorts = text; break;
            case ScriptPromptKind.Review: Review = text; break;
            case ScriptPromptKind.Talkshow: Talkshow = text; break;
            default: Whiteboard = text; break;
        }

        Status = "Đã khôi phục mẫu mặc định; bấm Lưu để áp dụng.";
    }

    private static string KindName(ScriptPromptKind kind) => kind switch
    {
        ScriptPromptKind.Shorts => "Shorts",
        ScriptPromptKind.Review => "Review phim",
        ScriptPromptKind.Talkshow => "Talkshow",
        _ => "Whiteboard"
    };
}
