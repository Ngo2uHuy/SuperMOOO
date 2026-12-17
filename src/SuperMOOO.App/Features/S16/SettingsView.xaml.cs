using System.ComponentModel;
using System.Reflection;
using System.Windows.Controls;
using System.Windows.Data;
using SuperMOOO.App.Shell;
using Wpf.Ui.Controls;

namespace SuperMOOO.App.Features.S16;

/// <summary>Nội dung mục được dựng khi mục lần đầu được chọn (dựng ~20 section lúc mở màn làm chậm lần mở đầu).</summary>
public sealed record SettingsSectionItem(string Id, string Title, SymbolRegular Icon, Type ContentType, Func<object> Create, string Group)
{
    private object? _content;

    public object Content => _content ??= Create();

    public object? CreatedContent => _content;

    public override string ToString() => Title;
}

[Screen("S16", "Cài đặt & hệ thống", ScreenRegistry.Release, 20)]
public partial class SettingsView : UserControl, IAsyncScreen, ISectionScreen
{
    private static readonly Dictionary<string, SymbolRegular> Icons = new()
    {
        ["appearance"] = SymbolRegular.PaintBrush24, ["paths"] = SymbolRegular.Folder24, ["apikeys"] = SymbolRegular.Key24,
        ["modelai"] = SymbolRegular.BrainCircuit24, ["worker"] = SymbolRegular.Bot24, ["ttslocal"] = SymbolRegular.PersonVoice24,
        ["platforms"] = SymbolRegular.Globe24, ["network"] = SymbolRegular.Server24, ["logs"] = SymbolRegular.DocumentText24,
        ["images"] = SymbolRegular.Image24, ["screens"] = SymbolRegular.Apps24, ["health"] = SymbolRegular.HeartPulse24, ["legacy"] = SymbolRegular.Archive24,
        ["scriptprompts"] = SymbolRegular.DocumentEdit24
    };

    // Số đầu là thứ tự nhóm trong danh sách; ListView chỉ gom nhóm khi các mục cùng nhóm nằm liền nhau.
    private static readonly Dictionary<string, string> Groups = new()
    {
        ["appearance"] = "Chung", ["paths"] = "Chung", ["screens"] = "Chung",
        ["apikeys"] = "AI & giọng", ["modelai"] = "AI & giọng", ["images"] = "AI & giọng", ["livellm"] = "AI & giọng", ["worker"] = "AI & giọng",
        ["ttslocal"] = "AI & giọng", ["lipsync"] = "AI & giọng", ["scriptprompts"] = "AI & giọng",
        ["platforms"] = "Nội dung & đăng bài", ["publishing"] = "Nội dung & đăng bài"
    };
    private static readonly string[] GroupOrder = ["Chung", "AI & giọng", "Nội dung & đăng bài", "Hệ thống"];

    public SettingsView(IServiceProvider services, AppAssemblies assemblies)
    {
        InitializeComponent();

        var sections = assemblies.Items
            .SelectMany(a => a.GetTypes())
            .Select(t => (Type: t, Attr: t.GetCustomAttribute<SettingsSectionAttribute>()))
            .Where(x => x.Attr is not null)
            .OrderBy(x => x.Attr!.Order)
            .Select(x => new SettingsSectionItem(x.Attr!.Id, x.Attr.Title, Icons.GetValueOrDefault(x.Attr.Id, SymbolRegular.Settings24), x.Type,
                () => Create(services, x.Type), Groups.GetValueOrDefault(x.Attr.Id, "Hệ thống")))
            .OrderBy(s => Array.IndexOf(GroupOrder, s.Group))
            .ToList();
        _sections = sections;
        var view = CollectionViewSource.GetDefaultView(sections);
        view.GroupDescriptions.Add(new PropertyGroupDescription(nameof(SettingsSectionItem.Group)));
        Sections.ItemsSource = view;
        Sections.SelectedIndex = 0;
    }

    private List<SettingsSectionItem> _sections = [];

    private object Create(IServiceProvider services, Type type)
    {
        var content = services.GetRequiredService(type);
        if (content is PublishingSettingsSection publishing)
            publishing.OpenNetworkRequested += (_, _) => Sections.SelectedItem = _sections.First(s => s.ContentType == typeof(NetworkSection));
        return content;
    }

    public Task StartSetupAsync()
    {
        var section = Sections.Items.OfType<SettingsSectionItem>().First(s => s.ContentType == typeof(AiWorkerSection));
        Sections.SelectedItem = section;
        return ((AiWorkerViewModel)((AiWorkerSection)section.Content).DataContext).InstallWorkerCommand.ExecuteAsync(null);
    }

    public void OpenSection(string id)
    {
        if (Sections.Items.OfType<SettingsSectionItem>().FirstOrDefault(s => s.Id == id) is { } section) Sections.SelectedItem = section;
    }

    public Task WhenLoadedAsync() =>
        Task.WhenAll(Sections.Items.OfType<SettingsSectionItem>().Select(s => s.CreatedContent).OfType<IAsyncScreen>().Select(s => s.WhenLoadedAsync()));
}
