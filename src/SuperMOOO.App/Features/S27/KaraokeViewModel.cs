using System.Collections.ObjectModel;
using System.IO;
using System.Text.RegularExpressions;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Workflows;
using SuperMOOO.Workflows.Auto;
using SuperMOOO.Workflows.Karaoke;

namespace SuperMOOO.App.Features.S27;

public sealed record BackgroundChoice(string Code, string Display);

/// <summary>Lựa chọn lần chạy trước của S27 (khoá "ui.s27"); Saved=false là chưa lưu lần nào nên giữ mặc định.</summary>
public sealed class KaraokeUiSettings
{
    public bool Saved { get; set; }
    public string Language { get; set; } = "";
    public string SeparationQuality { get; set; } = "";
    public double VocalPercent { get; set; }
    public string AudioBackground { get; set; } = "";
    public string BackgroundVideo { get; set; } = "";
    public string BackgroundImage { get; set; } = "";
    public string BackgroundColor { get; set; } = "";
    public bool Zoom { get; set; }
    public string TextColor { get; set; } = "";
    public string SungColor { get; set; } = "";
    public string FontName { get; set; } = "";
    public bool ShowTitle { get; set; }
    public string OutputFolder { get; set; } = "";
}

/// <summary>S27: một bài hát (video/audio) → video karaoke; chạy thành job trên màn, kết quả xem ở khung bên phải.</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class KaraokeViewModel(KaraokeService karaoke, IMediaProbe probe, ShellService shell, ISettingsStore settings,
    JobTracker tracker, IDialogService dialogs) : JobViewModelBase(tracker, dialogs)
{
    protected override string JobsOwner => JobOwner.Screen("S27");

    private const string SettingsKey = "ui.s27";
    private const string MediaFilter = "Bài hát (video, âm thanh)|*.mp4;*.mkv;*.mov;*.avi;*.webm;*.flv;*.ts;*.mp3;*.wav;*.flac;*.m4a;*.aac;*.ogg;*.opus;*.wma|Tất cả|*.*";
    private static readonly Regex Hex = new("^#[0-9A-Fa-f]{6}$");

    public static IReadOnlyList<BackgroundChoice> Backgrounds { get; } =
    [
        new(KaraokeBackground.Source, "Hình của video bài hát"), new(KaraokeBackground.Video, "Video khác (tự lặp/cắt theo bài)"),
        new(KaraokeBackground.Image, "Ảnh"), new(KaraokeBackground.Color, "Màu nền")
    ];

    public IReadOnlyList<KaraokeLanguage> Languages => KaraokeService.Languages;
    public IReadOnlyList<string> SeparationQualities { get; } = [Core.Models.SeparationQuality.Roformer, Core.Models.SeparationQuality.Mdx];
    public ObservableCollection<string> Results { get; } = [];

    [ObservableProperty] public partial string SourcePath { get; set; } = "";
    [ObservableProperty] public partial string SourceInfo { get; set; } = "";
    [ObservableProperty] public partial bool SourceIsVideo { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(ShowLyricsHint), nameof(AutoFontHint))]
    public partial KaraokeLanguage? Language { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(ShowLyricsHint))]
    public partial string Lyrics { get; set; } = "";

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(IsVideoBackground), nameof(IsImageBackground), nameof(IsColorBackground))]
    public partial BackgroundChoice Background { get; set; } = Backgrounds[0];

    [ObservableProperty] public partial string BackgroundVideo { get; set; } = "";
    [ObservableProperty] public partial string BackgroundImage { get; set; } = "";
    [ObservableProperty] public partial string BackgroundColor { get; set; } = "#101828";
    [ObservableProperty] public partial bool Zoom { get; set; } = true;
    [ObservableProperty] public partial string SeparationQuality { get; set; } = Core.Models.SeparationQuality.Default;
    [ObservableProperty] public partial double VocalPercent { get; set; }
    [ObservableProperty] public partial double PitchSemitones { get; set; }
    [ObservableProperty] public partial double TempoPercent { get; set; } = 100;
    [ObservableProperty] public partial string TextColor { get; set; } = "#FFFFFF";
    [ObservableProperty] public partial string SungColor { get; set; } = "#FF6600";
    [ObservableProperty] public partial string FontName { get; set; } = "";
    [ObservableProperty] public partial bool ShowTitle { get; set; }
    [ObservableProperty] public partial string Title { get; set; } = "";
    [ObservableProperty] public partial string OutputFolder { get; set; } = "";
    [ObservableProperty] public partial string? OutputVideo { get; set; }

    public bool IsVideoBackground => Background.Code == KaraokeBackground.Video;
    public bool IsImageBackground => Background.Code == KaraokeBackground.Image;
    public bool IsColorBackground => Background.Code == KaraokeBackground.Color;

    /// <summary>Whisper nhận diện tiếng Khmer kém: không có lời dán thì chữ và mốc sẽ sai nhiều.</summary>
    public bool ShowLyricsHint => Language?.Code == "km" && string.IsNullOrWhiteSpace(Lyrics);

    public string AutoFontHint => $"Để trống = tự chọn theo ngôn ngữ ({(Language is { Code: not "auto" } l ? KaraokeService.DefaultFont(l.Code) : "theo ngôn ngữ nhận diện được")}).";

    public event EventHandler<string>? ResultReady;

    private string _audioBackground = KaraokeBackground.Color;

    public Task LoadAsync()
    {
        var s = settings.Get<KaraokeUiSettings>(SettingsKey);
        Language = Languages.FirstOrDefault(l => l.Code == s.Language) ?? Languages[0];
        if (!s.Saved) return Task.CompletedTask;
        if (SeparationQualities.Contains(s.SeparationQuality)) SeparationQuality = s.SeparationQuality;
        VocalPercent = Math.Clamp(s.VocalPercent, 0, 30);
        if (s.AudioBackground is KaraokeBackground.Video or KaraokeBackground.Image or KaraokeBackground.Color) _audioBackground = s.AudioBackground;
        if (File.Exists(s.BackgroundVideo)) BackgroundVideo = s.BackgroundVideo;
        if (File.Exists(s.BackgroundImage)) BackgroundImage = s.BackgroundImage;
        if (Hex.IsMatch(s.BackgroundColor)) BackgroundColor = s.BackgroundColor;
        Zoom = s.Zoom;
        if (Hex.IsMatch(s.TextColor)) TextColor = s.TextColor;
        if (Hex.IsMatch(s.SungColor)) SungColor = s.SungColor;
        FontName = s.FontName;
        ShowTitle = s.ShowTitle;
        if (Directory.Exists(s.OutputFolder)) OutputFolder = s.OutputFolder;
        return Task.CompletedTask;
    }

    private void SaveSettings() => _ = settings.SetAsync(SettingsKey, new KaraokeUiSettings
    {
        Saved = true, Language = Language?.Code ?? "auto", SeparationQuality = SeparationQuality, VocalPercent = VocalPercent,
        AudioBackground = SourceIsVideo ? _audioBackground : Background.Code, BackgroundVideo = BackgroundVideo, BackgroundImage = BackgroundImage,
        BackgroundColor = BackgroundColor, Zoom = Zoom, TextColor = TextColor, SungColor = SungColor, FontName = FontName.Trim(),
        ShowTitle = ShowTitle, OutputFolder = OutputFolder
    });

    partial void OnSourcePathChanged(string value) => _ = InspectSourceAsync(value.Trim().Trim('"'));

    /// <summary>Nguồn là video thì mặc định lấy hình của chính nó; là audio thì dùng ảnh đã chọn, không có ảnh thì màu nền.</summary>
    private async Task InspectSourceAsync(string path)
    {
        SourceInfo = "";
        if (SourceKinds.IsUrl(path))
        {
            // Link tải bằng yt-dlp lúc chạy: coi là video (dùng hình của nó), tên bài để trống thì lấy tiêu đề video.
            SourceIsVideo = true;
            SourceInfo = "Link video: tải về khi bấm Tạo karaoke. Để trống tên bài thì dùng tiêu đề video.";
            Title = "";
            Background = Backgrounds[0];
            return;
        }

        if (!File.Exists(path)) { SourceIsVideo = false; return; }
        if (Title.Length == 0 || !ShowTitle) Title = Path.GetFileNameWithoutExtension(path);
        try
        {
            var info = await probe.ProbeAsync(path, CancellationToken.None);
            if (path != SourcePath.Trim().Trim('"')) return;
            if (info.Audio is null) { SourceInfo = "File này không có âm thanh."; SourceIsVideo = false; return; }
            SourceIsVideo = info.Video is not null && !KaraokeService.AudioExtensions.Contains(Path.GetExtension(path));
            SourceInfo = $"{(SourceIsVideo ? "Video" : "Âm thanh")} · {info.Duration:mm\\:ss}";
            Background = SourceIsVideo ? Backgrounds[0]
                : Backgrounds.First(b => b.Code == (_audioBackground == KaraokeBackground.Image && !File.Exists(BackgroundImage) ? KaraokeBackground.Color
                    : _audioBackground == KaraokeBackground.Video && !File.Exists(BackgroundVideo) ? KaraokeBackground.Color : _audioBackground));
        }
        catch (MediaProbeException e) { SourceInfo = "Không đọc được file: " + e.Message; SourceIsVideo = false; }
    }

    partial void OnBackgroundChanged(BackgroundChoice value)
    {
        if (value.Code != KaraokeBackground.Source && !SourceIsVideo) _audioBackground = value.Code;
    }

    [RelayCommand]
    private void PickSource()
    {
        if (Dialogs.OpenFile("Chọn bài hát (video hoặc âm thanh)", MediaFilter) is { } file) SourcePath = file;
    }

    [RelayCommand]
    private void PickBackgroundVideo()
    {
        if (Dialogs.OpenFile("Chọn video nền", "Video|*.mp4;*.mkv;*.mov;*.avi;*.webm|Tất cả|*.*") is { } file) BackgroundVideo = file;
    }

    [RelayCommand]
    private void PickBackgroundImage()
    {
        if (Dialogs.OpenFile("Chọn ảnh nền", "Ảnh|*.png;*.jpg;*.jpeg;*.webp;*.bmp|Tất cả|*.*") is { } file) BackgroundImage = file;
    }

    [RelayCommand]
    private void ChooseOutputFolder()
    {
        if (Dialogs.PickFolder("Chọn thư mục xuất karaoke") is { } folder) OutputFolder = folder;
    }

    /// <summary>Kết quả của lần dựng vừa xong hoặc của job đã xong được chọn ở khung tác vụ.</summary>
    public void ShowResult(string video)
    {
        OutputVideo = video;
        if (!Results.Contains(video)) Results.Insert(0, video);
        ResultReady?.Invoke(this, video);
    }

    [RelayCommand]
    private async Task StartAsync()
    {
        var source = SourcePath.Trim().Trim('"');
        if (source.Length == 0) { Dialogs.Error("Chọn, kéo thả file bài hát hoặc dán link video."); return; }
        if (Background.Code == KaraokeBackground.Source && !SourceIsVideo) { Dialogs.Error("Bài hát là file âm thanh: chọn nền là video khác, ảnh hoặc màu."); return; }
        if (!Hex.IsMatch(TextColor.Trim()) || !Hex.IsMatch(SungColor.Trim()) || IsColorBackground && !Hex.IsMatch(BackgroundColor.Trim()))
        {
            Dialogs.Error("Màu nhập dạng #RRGGBB, ví dụ #FF6600.");
            return;
        }

        var options = new KaraokeOptions
        {
            Language = Language?.Code ?? "auto", Lyrics = Lyrics, SeparationQuality = SeparationQuality, VocalVolume = Math.Round(VocalPercent) / 100,
            Background = Background.Code, BackgroundPath = IsVideoBackground ? BackgroundVideo : IsImageBackground ? BackgroundImage : null,
            BackgroundColor = BackgroundColor.Trim(), Zoom = Zoom, TextColor = TextColor.Trim(), SungColor = SungColor.Trim(),
            FontName = FontName.Trim().Length > 0 ? FontName.Trim() : null, ShowTitle = ShowTitle, Title = ShowTitle && Title.Trim().Length > 0 ? Title : null,
            PitchSemitones = (int)Math.Round(PitchSemitones), TempoPercent = (int)Math.Round(TempoPercent),
            OutputFolder = OutputFolder.Length > 0 ? OutputFolder : null
        };
        SaveSettings();
        var job = await RunJobAsync(ct => karaoke.StartAsync(source, options, ct), "Đang tạo video karaoke…");
        if (job is not null && PipelineResult.Value(job.Result, "video") is { } video) ShowResult(video);
    }

    [RelayCommand]
    private void OpenOutput()
    {
        if (OutputVideo is not null) Open(() => shell.OpenFile(OutputVideo));
    }

    [RelayCommand]
    private void OpenOutputFolder()
    {
        if (OutputVideo is not null) Open(() => shell.RevealFile(OutputVideo));
    }

    private void Open(Action action)
    {
        try { action(); }
        catch (IOException ex) { Dialogs.Error(ex.Message); }
    }
}
