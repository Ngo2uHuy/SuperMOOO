using System.Collections.ObjectModel;
using System.IO;
using System.Text.Json.Nodes;
using SuperMOOO.AI.Image;
using SuperMOOO.AI.Llm;
using SuperMOOO.AI.Music;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Publishing.OAuth;
using SuperMOOO.Workflows.Delivery;
using SuperMOOO.Workflows.Music;

namespace SuperMOOO.App.Features.S25;

[Service(ServiceLifetime.Transient)]
public sealed partial class MusicStudioViewModel : JobViewModelBase
{
    private const string ProjectFilter = "Dự án nhạc|*.music.json";
    private const string AudioFilter = "Âm thanh|*.wav;*.mp3;*.flac;*.m4a;*.ogg;*.opus;*.aac;*.mp4;*.webm|Mọi file|*.*";
    private readonly MusicStudioService _studio;
    private readonly JobTracker _tracker;
    private readonly ISettingsStore _settings;
    private readonly SunoMusicClient _suno;
    private readonly ShellService _shell;
    private readonly MusicService _music;

    public MusicStudioViewModel(MusicStudioService studio, JobTracker tracker, IDialogService dialogs,
        ISettingsStore settings, SunoMusicClient suno, ShellService shell, MusicService music,
        LlmProviderRegistry llm, ImageProviderRegistry images, OAuthConnectService oauth) : base(tracker, dialogs)
    {
        (_studio, _tracker, _settings, _suno, _shell, _music) = (studio, tracker, settings, suno, shell, music);
        ScriptAi = new(llm, settings, dialogs);
        ImageProviders = images.All.Select(x => new MusicChoice(x.Id, Labels.Term(x.Id))).ToList();
        ImageProvider = images.Selected.Id;
        AceStepUrl = settings.Get<MusicSettings>("ai.music").AceStepUrl;
        Destinations = new(oauth);
        ExportPicker.Changed += (_, _) => Project.Render.Export = ExportPicker.Export;
        PropertyChanged += (_, e) => { if (e.PropertyName is nameof(IsRunning) or nameof(Busy)) OnPropertyChanged(nameof(CanEdit)); };
    }

    protected override string? JobsOwner => JobOwner.Screen("S25");
    public bool CanEdit => !IsRunning && !Busy;
    public LlmPickerModel ScriptAi { get; }
    public DestinationPickerViewModel Destinations { get; }
    public DeliveryOptions Delivery { get; } = new();
    public static IReadOnlyList<MusicChoice> Providers { get; } = MusicService.Providers.Select(p => new MusicChoice(p.Id, p.Name))
        .Append(new("import", "Nhạc đã nhập (giữ file gốc)")).ToList();
    public static IReadOnlyList<int> Heights { get; } = [720, 1080];
    public ExportTargetPickerModel ExportPicker { get; } = new();
    public static IReadOnlyList<MusicChoice> DeliveryModesList { get; } = [new("review", "Chờ duyệt"), new("automatic", "Tự động đăng đúng giờ")];
    public static IReadOnlyList<MusicChoice> Privacies { get; } = [new("private", "Riêng tư"), new("unlisted", "Không công khai"), new("public", "Công khai")];
    public IReadOnlyList<MusicChoice> ImageProviders { get; }
    public ObservableCollection<MusicTrack> Tracks { get; } = [];
    public ObservableCollection<SunoTool> SunoTools { get; } = [];
    public ObservableCollection<string> SunoAudioUrls { get; } = [];
    public event Action<string>? PreviewRequested;
    public event Action? SunoFormChanged;
    public Func<JsonObject>? ReadSunoArguments { get; set; }

    [ObservableProperty] public partial MusicProject Project { get; set; } = new();
    [ObservableProperty] public partial MusicTrack? Selected { get; set; }
    [ObservableProperty] public partial string? ProjectPath { get; set; }
    [ObservableProperty] public partial bool Busy { get; set; }
    [ObservableProperty] public partial int PlanCount { get; set; } = 5;
    [ObservableProperty] public partial string ImageProvider { get; set; }
    [ObservableProperty] public partial string AceStepUrl { get; set; }
    [ObservableProperty] public partial string SunoStatus { get; set; } = "Chưa kết nối";
    [ObservableProperty] public partial SunoTool? SunoTool { get; set; }
    [ObservableProperty] public partial string SunoResult { get; set; } = "";
    [ObservableProperty] public partial string? SunoAudioUrl { get; set; }
    partial void OnSunoToolChanged(SunoTool? value) => SunoFormChanged?.Invoke();

    public async Task LoadAsync()
    {
        await SafeAsync(async () =>
        {
            SunoStatus = await _suno.IsConnectedAsync() ? "Đã kết nối tài khoản Suno" : "Chưa kết nối";
            await Destinations.LoadAsync();
        });
    }

    private async Task SafeAsync(Func<Task> action)
    {
        if (!CanEdit) return;
        Busy = true;
        try { await action(); }
        catch (OperationCanceledException) { Status = "Đã huỷ."; }
        catch (Exception e) { Dialogs.Error(e.Message); }
        finally { Busy = false; }
    }

    private void Display(MusicProject project, string? selectedId = null)
    {
        Project = project;
        ExportPicker.Load(project.Render.Export);
        Tracks.Clear();
        foreach (var track in project.Tracks) Tracks.Add(track);
        Selected = Tracks.FirstOrDefault(t => t.Id == selectedId) ?? Tracks.FirstOrDefault();
    }

    private async Task<bool> SaveCoreAsync()
    {
        var path = ProjectPath ?? Dialogs.SaveFile("Lưu dự án nhạc", ProjectFilter, "Playlist.music.json");
        if (path is null) return false;
        Project.Tracks = Tracks.ToList();
        await _studio.SaveAsync(Project, path);
        ProjectPath = path;
        return true;
    }

    [RelayCommand] private Task SaveAsync() => SafeAsync(async () => { if (await SaveCoreAsync()) Dialogs.Info("Dự án nhạc", "Đã lưu dự án và đường dẫn tài sản."); });

    [RelayCommand] private Task NewAsync() => SafeAsync(async () =>
    {
        if (Tracks.Count > 0 && !await SaveCoreAsync()) return;
        var path = Dialogs.SaveFile("Dự án nhạc mới", ProjectFilter, "Playlist.music.json");
        if (path is null) return;
        var project = new MusicProject();
        await _studio.SaveAsync(project, path);
        ProjectPath = path; Display(project);
    });

    [RelayCommand] private Task OpenAsync() => SafeAsync(async () =>
    {
        if (Tracks.Count > 0 && !await SaveCoreAsync()) return;
        var path = Dialogs.OpenFile("Mở dự án nhạc", ProjectFilter);
        if (path is null) return;
        var project = await _studio.LoadAsync(path);
        ProjectPath = path; Display(project);
    });

    [RelayCommand] private void AddTrack()
    {
        if (!CanEdit) return;
        if (Tracks.Count >= 100) { Dialogs.Error("Playlist tối đa 100 bài."); return; }
        Selected = new MusicTrack(); Tracks.Add(Selected);
    }

    [RelayCommand] private void RemoveTrack()
    {
        if (!CanEdit || Selected is null) return;
        var index = Tracks.IndexOf(Selected);
        Tracks.Remove(Selected); Selected = Tracks.ElementAtOrDefault(Math.Min(index, Tracks.Count - 1));
    }

    [RelayCommand] private void MoveTrack(string direction)
    {
        if (!CanEdit || Selected is null) return;
        var index = Tracks.IndexOf(Selected); var next = index + (direction == "up" ? -1 : 1);
        if (next >= 0 && next < Tracks.Count) Tracks.Move(index, next);
    }

    [RelayCommand] private Task ImportAsync() => SafeAsync(async () =>
    {
        var files = Dialogs.OpenFiles("Nhập bài nhạc", AudioFilter);
        if (files.Length == 0 || !await SaveCoreAsync()) return;
        await DirectAndReloadAsync((_, ct) => _studio.ImportAsync(Project, ProjectPath!, files, ct), "Đang nhập nhạc…");
    });

    [RelayCommand] private Task PlanAsync() => SafeAsync(async () =>
    {
        if (!await SaveCoreAsync()) return;
        await DirectAndReloadAsync((_, ct) => _studio.PlanAsync(Project, ProjectPath!, PlanCount, ScriptAi.ProviderId, ScriptAi.Model, ct), "Đang lập kế hoạch playlist…");
    });

    private async Task DirectAndReloadAsync(Func<IProgress<ProgressInfo>, CancellationToken, Task> work, string label)
    {
        var selected = Selected?.Id;
        try { await RunDirectAsync(work, label); }
        finally { if (File.Exists(ProjectPath)) Display(await _studio.LoadAsync(ProjectPath!), selected); }
    }

    [RelayCommand] private Task GenerateMusicAsync() => QueueAsync(true, false, false);
    [RelayCommand] private Task GenerateImagesAsync() => QueueAsync(false, true, false);
    [RelayCommand] private Task RenderAsync() => QueueAsync(false, false, true);

    private Task QueueAsync(bool music, bool images, bool render) => SafeAsync(async () =>
    {
        if (!await SaveCoreAsync()) return;
        var selected = Selected?.Id;
        CurrentJobId = null;
        try
        {
            await RunJobAsync(ct => render ? _studio.EnqueueRenderAsync(ProjectPath!, ct)
                : _studio.EnqueueGenerationAsync(ProjectPath!, music, images, ImageProvider, ct),
                render ? "Đang dựng playlist…" : music ? "Đang tạo nhạc…" : "Đang tạo ảnh nền…");
        }
        finally
        {
            // Huỷ theo dõi chưa có nghĩa worker đã ngừng ghi dự án.
            if (CurrentJobId is { } id) await _tracker.WaitAsync(id, null, CancellationToken.None);
            Display(await _studio.LoadAsync(ProjectPath!), selected);
        }
    });

    [RelayCommand] private Task PickImageAsync() => SafeAsync(async () =>
    {
        if (Selected is null) return;
        await SetImageAsync(Dialogs.OpenFile("Chọn ảnh nền", "Ảnh|*.png;*.jpg;*.jpeg;*.webp;*.bmp"));
    });

    /// <summary>Dùng chung cho hộp chọn file và kéo-thả; phần mở rộng do nơi gọi lọc.</summary>
    public Task SetImageAsync(string? file) => SafeAsync(async () =>
    {
        if (Selected is null || file is null || !await SaveCoreAsync()) return;
        Selected.ImagePath = file; Selected.ImagePrompt = ""; Selected.ImageGenerationKey = null;
        await SaveCoreAsync(); Display(Project, Selected.Id);
    });

    [RelayCommand] private void PickReference()
    {
        if (!CanEdit || Selected is null) return;
        SetReference(Dialogs.OpenFile("Chọn nhạc tham chiếu", AudioFilter));
    }

    public void SetReference(string? file)
    {
        if (!CanEdit || Selected is null || file is null) return;
        Selected.SourceAudioPath = file; Display(ProjectWithTracks(), Selected.Id);
    }

    [RelayCommand] private void ClearReference()
    {
        if (!CanEdit || Selected is null) return;
        Selected.SourceAudioPath = null; Display(ProjectWithTracks(), Selected.Id);
    }

    private MusicProject ProjectWithTracks() { Project.Tracks = Tracks.ToList(); return Project; }

    [RelayCommand] private void PlayTrack()
    {
        if (Selected?.AudioPath is { } path && File.Exists(path)) PreviewRequested?.Invoke(path);
        else Dialogs.Error("Bài này chưa có file nhạc. Tạo nhạc hoặc nhập file trước.");
    }

    [RelayCommand] private void PlayOutput()
    {
        var path = Project.Render.AudioOnly ? Project.OutputAudioPath : Project.OutputVideoPath;
        if (path is not null && File.Exists(path)) PreviewRequested?.Invoke(path);
        else Dialogs.Error("Chưa có kết quả playlist. Bấm Dựng playlist trước.");
    }

    [RelayCommand] private Task OpenOutputAsync() => SafeAsync(() =>
    {
        var path = Project.Render.AudioOnly ? Project.OutputAudioPath : Project.OutputVideoPath;
        if (path is null) throw new InvalidOperationException("Chưa có kết quả playlist.");
        _shell.RevealFile(path); return Task.CompletedTask;
    });

    [RelayCommand] private Task SaveAceSettingsAsync() => SafeAsync(async () =>
    {
        if (!Uri.TryCreate(AceStepUrl.Trim(), UriKind.Absolute, out var uri) || uri.Scheme != "http" || !uri.IsLoopback
            || uri.Port is 18089 or 18090 or 18091 || uri.AbsolutePath != "/" || !string.IsNullOrEmpty(uri.Query)
            || !string.IsNullOrEmpty(uri.Fragment) || !string.IsNullOrEmpty(uri.UserInfo))
            throw new ArgumentException("ACE-Step dùng HTTP loopback riêng, ví dụ http://127.0.0.1:8001; không dùng cổng TTS 18089–18091.");
        var config = _settings.Get<MusicSettings>("ai.music"); config.AceStepUrl = AceStepUrl.Trim();
        await _settings.SetAsync("ai.music", config);
        Dialogs.Info("ACE-Step", "Đã lưu địa chỉ máy chủ.");
    });

    [RelayCommand] private Task CheckProviderAsync() => SafeAsync(async () =>
    {
        var provider = Selected?.ProviderId;
        if (provider is null or "import") throw new InvalidOperationException("Chọn nhà cung cấp tạo nhạc cho bài trước.");
        var result = await _music.CheckAsync(provider, CancellationToken.None);
        Dialogs.Info("Kiểm tra nhà cung cấp", result.Message ?? "Đã kiểm tra.");
    });

    [RelayCommand] private Task ConnectSunoAsync() => SafeAsync(async () =>
    {
        await RunDirectAsync(async (_, ct) => { await _suno.ConnectAsync(ct); SunoStatus = "Đã kết nối tài khoản Suno"; }, "Đăng nhập Suno trong trình duyệt…");
    });

    [RelayCommand] private Task DisconnectSunoAsync() => SafeAsync(async () =>
    {
        await _suno.DisconnectAsync(CancellationToken.None); SunoTools.Clear(); SunoTool = null; SunoStatus = "Đã ngắt kết nối";
    });

    [RelayCommand] private Task LoadSunoToolsAsync() => SafeAsync(async () =>
    {
        await RunDirectAsync(async (_, ct) =>
        {
            var tools = await _suno.ListToolsAsync(ct); SunoTools.Clear();
            foreach (var tool in tools) SunoTools.Add(tool);
            SunoTool = SunoTools.FirstOrDefault(); SunoStatus = $"Đã tải {tools.Count} công cụ từ Suno";
        }, "Đang tải công cụ Suno…");
    });

    [RelayCommand] private Task RunSunoToolAsync() => SafeAsync(async () =>
    {
        if (SunoTool is null || ReadSunoArguments is null) throw new InvalidOperationException("Tải và chọn công cụ Suno trước.");
        var arguments = ReadSunoArguments(); var tool = SunoTool;
        if (!tool.ReadOnly && !await Dialogs.ConfirmAsync("Thực hiện công cụ Suno", $"{tool.Title}\nThao tác này có thể dùng credit hoặc thay đổi thư viện Suno theo mô tả công cụ.", "Thực hiện")) return;
        await RunDirectAsync(async (_, ct) =>
        {
            var result = await _suno.CallToolAsync(tool.Name, arguments, ct);
            var texts = new List<string>(); SunoAudioUrls.Clear(); CollectResult(result, "", texts);
            SunoResult = string.Join("\n", texts); SunoAudioUrl = SunoAudioUrls.FirstOrDefault();
        }, "Đang thực hiện công cụ Suno…");
    });

    private void CollectResult(JsonNode? node, string label, List<string> texts)
    {
        if (node is JsonObject obj) { foreach (var p in obj) CollectResult(p.Value, p.Key, texts); }
        else if (node is JsonArray array) { foreach (var item in array) CollectResult(item, label, texts); }
        else if (node is JsonValue value)
        {
            if (value.TryGetValue<string>(out var s))
            {
                if (s.TrimStart().StartsWith('{') || s.TrimStart().StartsWith('['))
                { try { CollectResult(JsonNode.Parse(s), label, texts); return; } catch (System.Text.Json.JsonException) { } }
                if (Uri.TryCreate(s, UriKind.Absolute, out var uri) && uri.Scheme == "https" &&
                    (uri.Host.EndsWith(".suno.ai", StringComparison.OrdinalIgnoreCase) || uri.Host.EndsWith(".suno.com", StringComparison.OrdinalIgnoreCase)) &&
                    (label.Contains("audio", StringComparison.OrdinalIgnoreCase) || uri.AbsolutePath.EndsWith(".mp3", StringComparison.OrdinalIgnoreCase) || uri.AbsolutePath.EndsWith(".wav", StringComparison.OrdinalIgnoreCase)))
                    if (!SunoAudioUrls.Contains(s)) SunoAudioUrls.Add(s);
                if (texts.Count < 150 && s.Length > 0) texts.Add(string.IsNullOrEmpty(label) || label == "text" ? s : $"{label}: {s}");
            }
            else if (texts.Count < 150) texts.Add($"{label}: {value}");
        }
    }

    [RelayCommand] private Task ImportSunoAudioAsync() => SafeAsync(async () =>
    {
        if (string.IsNullOrWhiteSpace(SunoAudioUrl) || !await SaveCoreAsync()) return;
        await DirectAndReloadAsync(async (_, ct) =>
        {
            var file = await _suno.DownloadAudioAsync(SunoAudioUrl, ct);
            await _studio.ImportAsync(Project, ProjectPath!, [file], ct);
        }, "Đang nhập nhạc từ Suno…");
    });

    [RelayCommand] private Task ScheduleAsync() => SafeAsync(async () =>
    {
        if (!await SaveCoreAsync()) return;
        Delivery.DestinationIds = Destinations.SelectedIds;
        if (Delivery.Mode == "automatic" && !await Dialogs.ConfirmAsync("Xếp lịch tự động", "Video playlist sẽ được đăng lên các kênh đã chọn đúng lịch. Tiếp tục?", "Xếp lịch")) return;
        var count = await _studio.ScheduleAsync(Project, Delivery);
        Dialogs.Info("Lịch đăng", $"Đã xếp {count} bài đăng. Xem và duyệt ở S14 → Đăng bài & lịch đăng.");
    });
}

public sealed record MusicChoice(string Value, string Label);
