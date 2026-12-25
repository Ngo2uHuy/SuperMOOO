using System.Collections.ObjectModel;
using System.IO;
using System.Text.Json;
using SuperMOOO.AI.Catalog;
using SuperMOOO.AI.Llm;
using SuperMOOO.AI.Tts;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Workflows.Audiobook;
using SuperMOOO.Workflows.TtsStudio;

namespace SuperMOOO.App.Features.S28;

public sealed record AudiobookChoice(string Value, string Label);

/// <summary>S28: dựng sách nói hai pha (chuẩn bị lời → đọc & dựng) trên một dự án JSON; mọi tác vụ dài chạy qua hàng đợi, hiện ở khung tác vụ của màn.</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class AudiobookViewModel : JobViewModelBase
{
    private const string ProjectFilter = "Dự án sách nói|*.audiobook.json";
    private const string SourceFilter = "Audio, video, văn bản|*.wav;*.mp3;*.flac;*.m4a;*.m4b;*.ogg;*.opus;*.aac;*.wma;*.mp4;*.mkv;*.mov;*.webm;*.avi;*.txt;*.epub|Mọi file|*.*";
    private const string ImageFilter = "Ảnh|*.png;*.jpg;*.jpeg;*.webp;*.bmp";
    private const string VideoFilter = "Video|*.mp4;*.mkv;*.mov;*.webm;*.avi";
    private const string AudioFilter = "Âm thanh|*.wav;*.mp3;*.flac;*.m4a;*.ogg;*.opus;*.aac";
    private readonly AudiobookService _service;
    private readonly JobTracker _tracker;
    private readonly ISettingsStore _settings;
    private readonly VoiceCatalogService _voices;
    private readonly ModelProfileService _models;
    private readonly VoiceSpeed _voiceSpeed;
    private readonly IAudioPlayer _player;
    private readonly AppPaths _paths;
    private readonly ShellService _shell;

    public AudiobookViewModel(AudiobookService service, JobTracker tracker, IDialogService dialogs, ISettingsStore settings, VoiceCatalogService voices,
        ModelProfileService models, VoiceSpeed voiceSpeed, IAudioPlayer player, AppPaths paths, ShellService shell, LlmProviderRegistry llm) : base(tracker, dialogs)
    {
        (_service, _tracker, _settings, _voices, _models, _voiceSpeed, _player, _paths, _shell) = (service, tracker, settings, voices, models, voiceSpeed, player, paths, shell);
        Retell = new(llm, settings, dialogs);
        ExportPicker.Changed += (_, _) => Project.Options.Export = ExportPicker.Export;
        PropertyChanged += (_, e) => { if (e.PropertyName is nameof(IsRunning) or nameof(Busy)) OnPropertyChanged(nameof(CanEdit)); };
    }

    protected override string? JobsOwner => JobOwner.Screen("S28");
    public bool CanEdit => !IsRunning && !Busy;
    public LlmPickerModel Retell { get; }
    public static IReadOnlyList<AudiobookChoice> SourceLanguages { get; } =
        [new("auto", "Tự nhận diện (auto)"), .. LanguageCatalog.All.Select(l => new AudiobookChoice(l.Code, $"{l.Name} ({l.Code})"))];
    public static IReadOnlyList<AudiobookChoice> TargetLanguages { get; } = [.. LanguageCatalog.All.Select(l => new AudiobookChoice(l.Code, $"{l.Name} ({l.Code})"))];
    public static IReadOnlyList<AudiobookChoice> RetellStyles { get; } =
    [
        new(AudiobookRetellStyles.Summary, "Tóm tắt ngắn"), new(AudiobookRetellStyles.Retell, "Kể lại đầy đủ bằng giọng văn khác"),
        new(AudiobookRetellStyles.KeyPoints, "Tóm tắt ý chính")
    ];
    public static IReadOnlyList<AudiobookChoice> Backgrounds { get; } =
        [new(AudiobookBackgrounds.Image, "Ảnh"), new(AudiobookBackgrounds.Video, "Video (lặp lại)"), new(AudiobookBackgrounds.Color, "Màu trơn")];
    public static IReadOnlyList<AudiobookChoice> Visualizers { get; } =
        [new(AudiobookVisualizers.None, "Không"), new(AudiobookVisualizers.Waves, "Sóng âm"), new(AudiobookVisualizers.Spectrum, "Phổ âm (cột tần số)")];
    public static IReadOnlyList<AudiobookChoice> LoudnessPresets { get; } =
    [
        new(AudiobookLoudness.YouTube, "YouTube / podcast (-16 LUFS, đỉnh -1,5 dB)"),
        new(AudiobookLoudness.Acx, "Chuẩn sách nói ACX (-19 LUFS, đỉnh -3 dB)")
    ];
    public static IReadOnlyList<int> Heights { get; } = [720, 1080];
    public ExportTargetPickerModel ExportPicker { get; } = new();
    public ObservableCollection<AudiobookChapter> Chapters { get; } = [];
    public ObservableCollection<VoiceInfo> Voices { get; } = [];
    public event Action<string>? PreviewRequested;

    [ObservableProperty] public partial AudiobookProject Project { get; set; } = new();
    [ObservableProperty] public partial AudiobookChapter? Selected { get; set; }
    [ObservableProperty] public partial string? ProjectPath { get; set; }
    [ObservableProperty] public partial bool Busy { get; set; }
    [ObservableProperty] public partial VoiceInfo? SelectedVoice { get; set; }
    [ObservableProperty] public partial double SplitThresholdDb { get; set; } = -35;
    [ObservableProperty] public partial double SplitMinSilence { get; set; } = 2.5;
    [ObservableProperty] public partial double SplitMinChapterMinutes { get; set; } = 3;

    public bool ModeKeep { get => Project.Options.Mode == AudiobookModes.Keep; set { if (value) SetMode(AudiobookModes.Keep); } }
    public bool ModeTranslate { get => Project.Options.Mode == AudiobookModes.Translate; set { if (value) SetMode(AudiobookModes.Translate); } }
    public bool ModeRetell { get => Project.Options.Mode == AudiobookModes.Retell; set { if (value) SetMode(AudiobookModes.Retell); } }
    public bool NeedsPrepare => !ModeKeep;

    public string SourceLanguage
    {
        get => Project.Options.SourceLanguage;
        set
        {
            if (value is null || value == Project.Options.SourceLanguage) return;
            Project.Options.SourceLanguage = value; OnPropertyChanged();
            if (ModeKeep) _ = ReloadVoicesAsync();
        }
    }

    public string TargetLanguage
    {
        get => Project.Options.TargetLanguage;
        set
        {
            if (value is null || value == Project.Options.TargetLanguage) return;
            Project.Options.TargetLanguage = value; OnPropertyChanged();
            if (!ModeKeep) _ = ReloadVoicesAsync();
        }
    }

    private void SetMode(string mode)
    {
        if (Project.Options.Mode == mode) return;
        Project.Options.Mode = mode;
        RaiseOptions();
        _ = ReloadVoicesAsync();
    }

    private void RaiseOptions()
    {
        foreach (var name in new[] { nameof(ModeKeep), nameof(ModeTranslate), nameof(ModeRetell), nameof(NeedsPrepare), nameof(SourceLanguage), nameof(TargetLanguage) })
            OnPropertyChanged(name);
    }

    partial void OnProjectChanged(AudiobookProject value) => RaiseOptions();
    partial void OnSelectedVoiceChanged(VoiceInfo? value) { if (value is not null) Project.Options.VoiceId = value.Id; }

    public async Task LoadAsync()
    {
        var defaults = Clone(_settings.Get<AudiobookOptions>("ui.s28"));
        // File đã bị xoá/đổi chỗ thì bỏ, tránh job lỗi vì đường dẫn cũ.
        if (!File.Exists(defaults.BgmPath)) defaults.BgmPath = null;
        if (!File.Exists(defaults.BackgroundPath)) defaults.BackgroundPath = null;
        if (defaults.Mode is not (AudiobookModes.Keep or AudiobookModes.Translate or AudiobookModes.Retell)) defaults = new AudiobookOptions();
        Display(new AudiobookProject { Options = defaults });
        await ReloadVoicesAsync();
    }

    private static AudiobookOptions Clone(AudiobookOptions options) =>
        JsonSerializer.Deserialize<AudiobookOptions>(JsonSerializer.Serialize(options)) ?? new AudiobookOptions();

    private async Task SafeAsync(Func<Task> action)
    {
        if (!CanEdit) return;
        Busy = true;
        try { await action(); }
        catch (OperationCanceledException) { Status = "Đã huỷ."; }
        catch (Exception e) { Dialogs.Error(e.Message); }
        finally { Busy = false; }
    }

    private void Display(AudiobookProject project, string? selectedId = null)
    {
        SelectedVoice = null;
        Project = project;
        ExportPicker.Load(project.Options.Export);
        Chapters.Clear();
        foreach (var chapter in project.Chapters) Chapters.Add(chapter);
        Selected = Chapters.FirstOrDefault(c => c.Id == selectedId) ?? Chapters.FirstOrDefault();
        RefreshTempInfo();
        if (!string.IsNullOrWhiteSpace(project.Options.LlmProvider) && LlmProviderSpec.All.Any(p => p.Id == project.Options.LlmProvider))
        {
            Retell.ProviderId = project.Options.LlmProvider;
            if (!string.IsNullOrWhiteSpace(project.Options.LlmModel)) Retell.Model = project.Options.LlmModel;
        }
    }

    private async Task ReloadVoicesAsync()
    {
        var code = ModeKeep ? SourceLanguage : TargetLanguage;
        var language = string.IsNullOrWhiteSpace(code) || code == "auto" ? "vi" : code;
        IReadOnlyList<VoiceInfo> list;
        try { list = await _voices.ListAsync(language); }
        catch (ProviderException) { list = []; }
        var keep = SelectedVoice?.Id ?? Project.Options.VoiceId;
        Voices.Sync(list, v => v.Id, v => v);
        var fallback = _models.DefaultVoice(language).Voice;
        SelectedVoice = Voices.FirstOrDefault(v => v.Id == keep) ?? Voices.FirstOrDefault(v => v.Id == fallback) ?? Voices.FirstOrDefault();
    }

    private async Task<bool> SaveCoreAsync()
    {
        var path = ProjectPath ?? Dialogs.SaveFile("Lưu dự án sách nói", ProjectFilter, "SachNoi.audiobook.json");
        if (path is null) return false;
        Project.Chapters = Chapters.ToList();
        if (SelectedVoice is not null) Project.Options.VoiceId = SelectedVoice.Id;
        Project.Options.LlmProvider = Retell.ProviderId;
        Project.Options.LlmModel = Retell.Model;
        await _service.SaveAsync(Project, path);
        ProjectPath = path;
        _ = _settings.SetAsync("ui.s28", Clone(Project.Options));
        return true;
    }

    [RelayCommand] private Task SaveAsync() => SafeAsync(async () => { if (await SaveCoreAsync()) Dialogs.Info("Sách nói", "Đã lưu dự án."); });

    [RelayCommand] private Task NewAsync() => SafeAsync(async () =>
    {
        if (Chapters.Count > 0 && !await SaveCoreAsync()) return;
        var path = Dialogs.SaveFile("Dự án sách nói mới", ProjectFilter, "SachNoi.audiobook.json");
        if (path is null) return;
        var project = new AudiobookProject { Options = Clone(Project.Options) };
        await _service.SaveAsync(project, path);
        ProjectPath = path; Display(project); await ReloadVoicesAsync();
    });

    [RelayCommand] private Task OpenAsync() => SafeAsync(async () =>
    {
        if (Chapters.Count > 0 && !await SaveCoreAsync()) return;
        var path = Dialogs.OpenFile("Mở dự án sách nói", ProjectFilter);
        if (path is null) return;
        var project = await _service.LoadAsync(path);
        ProjectPath = path; Display(project); await ReloadVoicesAsync();
    });

    [RelayCommand] private Task AddFilesAsync() => AddFilesAsync(Dialogs.OpenFiles("Thêm chương (audio, video, .txt, .epub)", SourceFilter));

    /// <summary>Dùng chung cho hộp chọn file và kéo-thả; mỗi file một chương (epub: mỗi trang nội dung một chương), sắp tên tự nhiên.</summary>
    public Task AddFilesAsync(IReadOnlyList<string>? files) => SafeAsync(async () =>
    {
        if (files is null || files.Count == 0) return;
        var supported = files.Where(AudiobookImporter.IsSupported).ToList();
        if (supported.Count == 0) throw new InvalidOperationException("Chỉ nhận audio, video, .txt hoặc .epub.");
        var added = await _service.ImportAsync(supported);
        if (Chapters.Count + added.Count > 500) throw new InvalidOperationException("Sách nói tối đa 500 chương.");
        foreach (var chapter in added) Chapters.Add(chapter);
        Selected = added.FirstOrDefault() ?? Selected;
    });

    [RelayCommand] private void RemoveChapter()
    {
        if (!CanEdit || Selected is null) return;
        var index = Chapters.IndexOf(Selected);
        Chapters.Remove(Selected); Selected = Chapters.ElementAtOrDefault(Math.Min(index, Chapters.Count - 1));
    }

    [RelayCommand] private void MoveChapter(string direction)
    {
        if (!CanEdit || Selected is null) return;
        var index = Chapters.IndexOf(Selected); var next = index + (direction == "up" ? -1 : 1);
        if (next >= 0 && next < Chapters.Count) Chapters.Move(index, next);
    }

    [RelayCommand] private void SortChapters()
    {
        if (!CanEdit) return;
        var selected = Selected;
        var sorted = Chapters.OrderBy(c => c.Title, Comparer<string>.Create(AudiobookImporter.NaturalCompare)).ToList();
        Chapters.Clear();
        foreach (var chapter in sorted) Chapters.Add(chapter);
        Selected = selected;
    }

    [RelayCommand] private Task SplitBySilenceAsync() => SafeAsync(async () =>
    {
        var chapter = Selected ?? throw new InvalidOperationException("Chọn chương audio cần tách.");
        List<AudiobookChapter>? parts = null;
        if (!await RunDirectAsync(async (p, ct) => parts = await _service.SplitBySilenceAsync(chapter, SplitThresholdDb, SplitMinSilence, SplitMinChapterMinutes * 60, p, ct),
                "Đang dò khoảng lặng…") || parts is null) return;
        var index = Chapters.IndexOf(chapter);
        Chapters.RemoveAt(index);
        for (var k = 0; k < parts.Count; k++) Chapters.Insert(index + k, parts[k]);
        Selected = parts[0];
        Dialogs.Info("Tách chương", $"Đã tách thành {parts.Count} chương. Sửa tên từng chương; muốn bỏ một điểm cắt thì chọn chương sau điểm đó và bấm Gộp với chương trước.");
    });

    [RelayCommand] private void MergeWithPrevious()
    {
        if (!CanEdit || Selected is not { } chapter) return;
        var index = Chapters.IndexOf(chapter);
        var previous = Chapters.ElementAtOrDefault(index - 1);
        if (previous is null || previous.IsText || chapter.IsText || previous.SourcePath != chapter.SourcePath
            || previous.ClipEnd is not { } end || chapter.ClipStart is not { } start || Math.Abs(end - start) > 0.01)
        {
            Dialogs.Error("Chỉ gộp được hai phần liền nhau của cùng một file đã tách theo khoảng lặng.");
            return;
        }
        previous.ClipEnd = chapter.ClipEnd;
        Chapters.RemoveAt(index);
        Selected = previous;
        OnPropertyChanged(nameof(Selected));
    }

    [RelayCommand] private void ResetPrepared()
    {
        if (!CanEdit || Selected is null) return;
        Selected.PreparedKey = null;
        Dialogs.Info("Chuẩn bị lại", "Chương này sẽ được dịch/viết lại ở lần Chuẩn bị lời tới (lời đang sửa sẽ bị thay).");
    }

    [RelayCommand] private void PickChapterImage()
    {
        if (!CanEdit || Selected is null || Dialogs.OpenFile("Ảnh riêng cho chương", ImageFilter) is not { } file) return;
        Selected.ImagePath = file; OnPropertyChanged(nameof(Selected));
    }

    [RelayCommand] private void ClearChapterImage()
    {
        if (!CanEdit || Selected is null) return;
        Selected.ImagePath = null; OnPropertyChanged(nameof(Selected));
    }

    [RelayCommand] private void PickBackground()
    {
        if (!CanEdit) return;
        var video = Project.Options.Background == AudiobookBackgrounds.Video;
        if (Dialogs.OpenFile(video ? "Chọn video nền" : "Chọn ảnh nền", video ? VideoFilter : ImageFilter) is not { } file) return;
        Project.Options.BackgroundPath = file; OnPropertyChanged(nameof(Project));
    }

    [RelayCommand] private void PickBgm()
    {
        if (!CanEdit || Dialogs.OpenFile("Chọn nhạc nền", AudioFilter) is not { } file) return;
        Project.Options.BgmPath = file; OnPropertyChanged(nameof(Project));
    }

    [RelayCommand] private void ClearBgm()
    {
        if (!CanEdit) return;
        Project.Options.BgmPath = null; OnPropertyChanged(nameof(Project));
    }

    [RelayCommand] private void PickOutputFolder()
    {
        if (!CanEdit || Dialogs.PickFolder("Thư mục xuất sách nói") is not { } folder) return;
        Project.OutputFolder = folder; OnPropertyChanged(nameof(Project));
    }

    [ObservableProperty] public partial string TempInfo { get; set; } = "";

    private void RefreshTempInfo()
    {
        if (ProjectPath is null) { TempInfo = ""; return; }
        var (files, bytes) = _service.MeasureTemp(Project, ProjectPath);
        TempInfo = files == 0 ? "File tạm: không có." : $"File tạm: {files} file, {bytes / 1048576.0:0.#} MB.";
    }

    /// <summary>Chỉ xoá file trung gian trong thư mục render của dự án; file xuất cuối, file nguồn và file dự án giữ nguyên.</summary>
    [RelayCommand] private Task CleanTempAsync() => SafeAsync(async () =>
    {
        if (ProjectPath is null) { Dialogs.Error("Lưu dự án trước (chưa có thư mục file tạm)."); return; }
        var (files, bytes) = _service.MeasureTemp(Project, ProjectPath);
        TempInfo = files == 0 ? "File tạm: không có." : $"File tạm: {files} file, {bytes / 1048576.0:0.#} MB.";
        if (files == 0) { Dialogs.Info("Sách nói", "Không có file tạm để dọn."); return; }
        if (!await Dialogs.ConfirmAsync("Dọn file tạm", $"Xoá {files} file trung gian ({bytes / 1048576.0:0.#} MB) trong thư mục render của dự án?\n" +
                "File xuất cuối, file nguồn và file dự án được giữ nguyên; lần dựng sau phải đọc/dựng lại từ đầu.", "Xoá", "Giữ lại")) return;
        var done = await _service.CleanTempAsync(Project, ProjectPath);
        RefreshTempInfo();
        Dialogs.Info("Sách nói", $"Đã dọn {done.Files} file ({done.Bytes / 1048576.0:0.#} MB).");
    });

    [RelayCommand] private Task PrepareAsync() => QueueAsync(true);
    [RelayCommand] private Task ProduceAsync() => QueueAsync(false);

    private Task QueueAsync(bool prepare) => SafeAsync(async () =>
    {
        if (!await SaveCoreAsync()) return;
        var selected = Selected?.Id;
        CurrentJobId = null;
        try
        {
            var done = await RunJobAsync(ct => _service.EnqueueAsync(ProjectPath!, prepare, ct), prepare ? "Đang chuẩn bị lời…" : "Đang đọc và dựng sách nói…");
            if (done is not null)
                Dialogs.Info("Sách nói", prepare ? "Đã chuẩn bị lời. Kiểm tra, sửa lời từng chương rồi bấm Đọc & dựng." : "Đã xuất sách nói.");
        }
        finally
        {
            // Huỷ theo dõi chưa có nghĩa worker đã ngừng ghi dự án.
            if (CurrentJobId is { } id) await _tracker.WaitAsync(id, null, CancellationToken.None);
            Display(await _service.LoadAsync(ProjectPath!), selected);
            await ReloadVoicesAsync();
        }
    });

    [RelayCommand] private void PlaySource()
    {
        if (Selected is { IsText: false, SourcePath: { } path } && File.Exists(path)) PreviewRequested?.Invoke(path);
        else Dialogs.Error("Chương này không có file audio/video để nghe.");
    }

    private string? OutputPath => Project.OutputVideoPath ?? Project.OutputM4bPath ?? Project.OutputMp3Path;

    [RelayCommand] private void PlayOutput()
    {
        if (OutputPath is { } path && File.Exists(path)) PreviewRequested?.Invoke(path);
        else Dialogs.Error("Chưa có kết quả. Bấm Đọc & dựng trước.");
    }

    [RelayCommand] private void OpenOutput()
    {
        if (OutputPath is { } path && File.Exists(path)) _shell.RevealFile(path);
        else Dialogs.Error("Chưa có kết quả. Bấm Đọc & dựng trước.");
    }

    [RelayCommand]
    private Task PreviewVoiceAsync(CancellationToken ct) => GuardAsync(async () =>
    {
        var voice = SelectedVoice ?? throw new InvalidOperationException("Chưa chọn giọng đọc.");
        var code = ModeKeep ? SourceLanguage : TargetLanguage;
        var language = code == "auto" ? null : code;
        var text = (Selected?.Text ?? "").Trim();
        if (text.Length > 200) text = text[..200];
        _player.Play(text.Length == 0
            ? await _voiceSpeed.PreviewAsync(voice.Id, language, Project.Options.Speed, ct)
            : await _voiceSpeed.SynthesizeAsync(new TtsRequest(text, voice.Id, Path.Combine(_paths.CacheDir("preview"), $"s28-{Guid.NewGuid():N}.wav"), language),
                Project.Options.Speed, ct));
    });

    /// <summary>Dừng cả khi giọng còn đang tạo: nút loa bị khoá trong lúc chờ nên nút dừng phải huỷ được lượt đó.</summary>
    [RelayCommand]
    private void StopAudio()
    {
        PreviewVoiceCommand.Cancel();
        _player.Stop();
    }
}
