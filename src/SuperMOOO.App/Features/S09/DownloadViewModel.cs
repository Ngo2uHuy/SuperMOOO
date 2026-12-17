using System.IO;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Windows.Data;
using SuperMOOO.App.Controls;
using SuperMOOO.Data.Repositories.Files;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Social.Comments;
using SuperMOOO.Social.Crawlers;
using SuperMOOO.Social.Download;
using SuperMOOO.Social.Reports;

namespace SuperMOOO.App.Features.S09;

public sealed record FormatOption(DownloadFormat Value, string Label);
public sealed record CatalogSortOption(string Value, string Label);
public sealed record PlatformChoice(string Id, string Name);
public sealed record ContentTypeOption(string Value, string Label);

public enum InputKind { Auto, Video, Channel, Search, Hashtag, Trending }

public sealed record KindChoice(InputKind Kind, string Label, string Tip);

public sealed partial class HistoryRow(MediaFileRecord file) : ObservableObject
{
    public MediaFileRecord File { get; } = file;
    [ObservableProperty]
    public partial bool IsChecked { get; set; }

    public string Name => System.IO.Path.GetFileName(File.Path);
    public string Path => File.Path;
    public string Kind => Labels.FileKind(File.Kind);
    public string Operation => Labels.FileOperation(File.Operation);
    public string Size => File.SizeBytes is { } b ? $"{b / 1048576.0:N1} MB" : "";
    public string Source => File.SourceUrl ?? "";
}

/// <summary>S09: một ô nhập thông minh (link/kênh/từ khoá/hashtag) → bảng kết quả chung → tải, xuất Excel, lưu thư viện, lấy bình luận.</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class DownloadViewModel(BatchDownloadService batch, UrlListImporter importer,
    IDownloader downloader, VideoCatalogService catalog, CrawlService crawl, DiscoveryService discovery, IContentStore content,
    CommentCampaignService comments, ReportExporter exporter, ThumbnailLoader thumbnails, MediaLibraryService library,
    DownloadFolders folders, ISettingsStore settings, IDialogService dialogs, ShellService shell) : ObservableObject
{
    private const string ExcelFilter = "Danh sách link (*.xlsx;*.csv;*.txt)|*.xlsx;*.csv;*.txt";
    private const string TableFilter = "Excel (*.xlsx)|*.xlsx|CSV (*.csv)|*.csv";

    private CancellationTokenSource? _run;

    public IReadOnlyList<DownloadFormat> Formats { get; } = Enum.GetValues<DownloadFormat>();
    public IReadOnlyList<FormatOption> FormatOptions { get; } = [.. Enum.GetValues<DownloadFormat>().Select(f => new FormatOption(f, Labels.Format(f)))];

    [ObservableProperty]
    public partial DownloadFormat SelectedFormat { get; set; }

    [ObservableProperty]
    public partial string FolderText { get; set; } = "";

    [ObservableProperty]
    public partial bool NoWatermark { get; set; } = true;

    [ObservableProperty]
    public partial int SelectedTab { get; set; }

    // Bỏ qua lưu lại khi chính LoadAsync đặt giá trị từ cấu hình.
    private bool _loading;

    partial void OnSelectedFormatChanged(DownloadFormat value) => SaveDefaults(s => s.Format = value);
    partial void OnNoWatermarkChanged(bool value) => SaveDefaults(s => s.NoWatermark = value);

    private void SaveDefaults(Action<DownloadSettings> apply)
    {
        if (_loading) return;
        var s = settings.Get<DownloadSettings>("download");
        apply(s);
        _ = settings.SetAsync("download", s);
    }

    public async Task LoadAsync()
    {
        PlexServerUrl = settings.Get<PlexDownloadSettings>("download.plex").ServerUrl;
        var defaults = settings.Get<DownloadSettings>("download");
        _loading = true;
        SelectedFormat = defaults.Format;
        NoWatermark = defaults.NoWatermark;
        _loading = false;
        FolderText = folders.Resolve();
        SelectedPlatform ??= Platforms[0];
        SelectedKind ??= Kinds[0];
        RefreshInputState();
        await RefreshAsync();
    }

    [RelayCommand]
    private async Task ChooseFolderAsync()
    {
        var folder = dialogs.PickFolder("Chọn thư mục tải");
        if (folder is null) return;
        var s = settings.Get<DownloadSettings>("download");
        s.DownloadDir = folder;
        await settings.SetAsync("download", s);
        FolderText = folder;
    }

    [RelayCommand]
    private Task OpenFolderAsync() => Guard(() =>
    {
        Directory.CreateDirectory(FolderText);
        shell.OpenFolder(FolderText);
        return Task.CompletedTask;
    });

    private async Task Guard(Func<Task> action)
    {
        try
        {
            await action();
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or DownloadException or IOException or InvalidDataException
            or UnauthorizedAccessException or System.Net.Http.HttpRequestException or OperationCanceledException or System.Text.Json.JsonException
            or System.ComponentModel.Win32Exception or System.Runtime.InteropServices.ExternalException)
        {
            dialogs.Error(ex.Message);
        }
    }
}
