using System.Collections.ObjectModel;
using System.Globalization;
using System.IO;
using System.Net.Http;
using System.Text.Json;
using SuperMOOO.App.Controls;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Social.Listening;
using SuperMOOO.Social.Reports;

namespace SuperMOOO.App.Features.S26;

public sealed record MusicChartDisplayRow(MusicChartRow Item)
{
    public int Rank => Item.Rank;
    public string Title => Item.Title;
    public string Artist => Item.Artist;
    public string Genre => string.IsNullOrWhiteSpace(Item.Genre) ? "—" : Item.Genre;
    public string Metric => Item.MetricValue?.ToString("N0", CultureInfo.CurrentCulture) ?? "—";
    public string Change => Item.PreviousRank is { } previous ? (previous - Item.Rank) switch
    {
        > 0 => $"↑ {previous - Item.Rank}",
        < 0 => $"↓ {Item.Rank - previous}",
        _ => "= 0"
    } : "—";
}

public sealed record MusicChartHistoryItem(MusicChartSnapshot Snapshot)
{
    public string Label => $"{(Snapshot.ChartDate?.ToString("dd/MM/yyyy") ?? Snapshot.FetchedAt.ToLocalTime().ToString("dd/MM/yyyy HH:mm"))} · " +
        (Snapshot.Imported ? "CSV nhập" : "Nguồn trực tiếp") + $" · {Snapshot.Rows.Count} bài";
}

[Service(ServiceLifetime.Transient)]
public sealed partial class MusicChartsViewModel(MusicChartsService service, ReportExporter exporter, ShellService shell, IDialogService dialogs, ISettingsStore settings) : ObservableObject
{
    private const string FilterSection = "viral.filter.music";
    private MusicChartSnapshot? _snapshot;
    private readonly CancellationTokenSource _scope = new();
    public IReadOnlyList<MusicChartSource> Platforms => MusicChartsCatalog.Sources;
    public IReadOnlyList<MusicChartOption> Countries => MusicChartsCatalog.Countries;
    public IReadOnlyList<MusicChartOption> Periods => MusicChartsCatalog.Periods;
    public IReadOnlyList<int> Limits { get; } = [10, 50, 100, 500];
    public ObservableCollection<MusicChartDisplayRow> Rows { get; } = [];
    public ObservableCollection<MusicChartHistoryItem> History { get; } = [];

    [ObservableProperty, NotifyPropertyChangedFor(nameof(Hint), nameof(CanFetch)), NotifyCanExecuteChangedFor(nameof(FetchCommand), nameof(RefreshCommand))]
    public partial string Platform { get; set; } = MusicChartsCatalog.Sources.Any(x => x.Id == settings.Get<ViralFilterSettings>(FilterSection).Platform) ? settings.Get<ViralFilterSettings>(FilterSection).Platform! : "apple";
    [ObservableProperty] public partial string Country { get; set; } = MusicChartsCatalog.Countries.Any(x => x.Value == settings.Get<ViralFilterSettings>(FilterSection).Region) ? settings.Get<ViralFilterSettings>(FilterSection).Region! : "VN";
    [ObservableProperty] public partial string Period { get; set; } = MusicChartsCatalog.Periods.Any(x => x.Value == settings.Get<ViralFilterSettings>(FilterSection).Period) ? settings.Get<ViralFilterSettings>(FilterSection).Period! : "current";
    [ObservableProperty] public partial string Query { get; set; } = "";
    [ObservableProperty] public partial string GenreFilter { get; set; } = "";
    [ObservableProperty] public partial int Limit { get; set; } = 50;
    [ObservableProperty] public partial DateTime? ImportDate { get; set; } = DateTime.Today;
    [ObservableProperty] public partial string ImportSourceUrl { get; set; } = "";
    [ObservableProperty] public partial MusicChartHistoryItem? SelectedHistory { get; set; }
    [ObservableProperty] public partial MusicChartDisplayRow? Selected { get; set; }
    [ObservableProperty] public partial string Status { get; set; } = "Chọn nguồn và lấy bảng xếp hạng hoặc nhập CSV có nguồn.";
    [ObservableProperty] public partial string ScopeText { get; set; } = "Chưa chọn bản chụp dữ liệu.";
    [ObservableProperty] public partial string Summary { get; set; } = "";
    [ObservableProperty] public partial string MetricHeader { get; set; } = "Chỉ số nguồn";
    [ObservableProperty] public partial bool AutoRefresh { get; set; }
    [ObservableProperty, NotifyPropertyChangedFor(nameof(CanEdit), nameof(CanFetch)), NotifyCanExecuteChangedFor(nameof(FetchCommand), nameof(RefreshCommand))]
    public partial bool IsBusy { get; set; }

    public bool CanEdit => !IsBusy;
    public bool CanFetch => !IsBusy && MusicChartsCatalog.Sources.Any(x => x.Id == Platform && x.SupportsLive) && Period == "current";
    public string Hint => MusicChartsCatalog.Sources.FirstOrDefault(x => x.Id == Platform)?.Hint ?? "Nguồn chưa hỗ trợ.";
    private MusicChartFilter Filter() => new(Platform, Country, Period);
    private bool CanLoad() => CanFetch;

    partial void OnPlatformChanged(string value) => ScopeChanged();
    partial void OnCountryChanged(string value) => ScopeChanged();
    partial void OnPeriodChanged(string value) => ScopeChanged();
    partial void OnQueryChanged(string value) => ShowRows();
    partial void OnGenreFilterChanged(string value) => ShowRows();
    partial void OnLimitChanged(int value) => ShowRows();
    partial void OnSelectedHistoryChanged(MusicChartHistoryItem? value)
    {
        if (value is not null) ApplySnapshot(value.Snapshot);
    }

    private void ScopeChanged()
    {
        _ = settings.SetAsync(FilterSection, new ViralFilterSettings { Platform = Platform, Region = Country, Period = Period });
        FetchCommand.Cancel();
        RefreshCommand.Cancel();
        _snapshot = null;
        History.Clear();
        SelectedHistory = null;
        Rows.Clear();
        Selected = null;
        Summary = "";
        ScopeText = "Chưa chọn bản chụp dữ liệu.";
        Status = Hint;
        OnPropertyChanged(nameof(CanFetch));
        FetchCommand.NotifyCanExecuteChanged();
        RefreshCommand.NotifyCanExecuteChanged();
    }

    [RelayCommand(CanExecute = nameof(CanLoad), IncludeCancelCommand = true)]
    private Task FetchAsync(CancellationToken ct) => LoadAsync(false, ct);

    [RelayCommand(CanExecute = nameof(CanLoad), IncludeCancelCommand = true)]
    private Task RefreshAsync(CancellationToken ct) => LoadAsync(true, ct);

    private async Task LoadAsync(bool refresh, CancellationToken ct)
    {
        var filter = Filter();
        IsBusy = true;
        Status = "Đang lấy bảng xếp hạng từ nguồn…";
        try
        {
            var snapshot = await service.GetAsync(filter, refresh, ct);
            if (filter != Filter() || ct.IsCancellationRequested) return;
            ApplySnapshot(snapshot);
            await ReadHistoryAsync(filter, ct);
            dialogs.Info("Đã cập nhật", $"{snapshot.Rows.Count} bài từ {snapshot.SourceTitle}.");
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested) { Status = "Đã dừng lấy dữ liệu."; }
        catch (Exception ex) when (ex is ArgumentException or FormatException or ProviderException or JsonException or InvalidDataException or IOException or HttpRequestException or NotSupportedException)
        { Status = "Không lấy được dữ liệu. Có thể mở nguồn hoặc xem bản đã lưu."; dialogs.Error(ex.Message); }
        finally { IsBusy = false; }
    }

    [RelayCommand]
    private async Task LoadHistoryAsync()
    {
        var filter = Filter();
        try { await ReadHistoryAsync(filter, _scope.Token); }
        catch (Exception ex) when (ex is FormatException or JsonException or ArgumentException or IOException or UnauthorizedAccessException or InvalidDataException) { dialogs.Error(ex.Message); }
    }

    private async Task ReadHistoryAsync(MusicChartFilter filter, CancellationToken ct)
    {
        var snapshots = await service.HistoryAsync(filter, ct);
        if (filter != Filter()) return;
        History.Clear();
        foreach (var snapshot in snapshots) History.Add(new(snapshot));
        Status = History.Count == 0 ? "Chưa có bản chụp đã lưu cho phạm vi này." : $"Có {History.Count} bản chụp đã lưu cho phạm vi này.";
    }

    private void ApplySnapshot(MusicChartSnapshot snapshot)
    {
        if (snapshot.Filter != Filter()) return;
        _snapshot = snapshot;
        Selected = null;
        MetricHeader = MusicChartsCatalog.MetricLabel(snapshot.Rows.FirstOrDefault()?.MetricKind ?? "rank");
        ScopeText = $"{snapshot.SourceTitle} · {snapshot.Filter.Country} · {snapshot.Filter.Period} · " +
            $"Kỳ {snapshot.ChartDate?.ToString("dd/MM/yyyy") ?? "hiện tại"} · lấy {snapshot.FetchedAt.ToLocalTime():dd/MM/yyyy HH:mm} (giờ máy)" +
            (snapshot.Imported ? " · CSV nhập" : snapshot.FromCache ? " · bộ nhớ đệm" : " · nguồn trực tiếp") +
            (snapshot.ComparedAt is { } date ? $" · so với {date:dd/MM/yyyy}" : " · chưa có kỳ so sánh");
        ShowRows();
    }

    private void ShowRows()
    {
        Rows.Clear();
        Selected = null;
        if (_snapshot is not { } snapshot) return;
        var query = Query.Trim();
        var genre = GenreFilter.Trim();
        foreach (var row in snapshot.Rows.Where(x => x.Rank <= Limit)
            .Where(x => query.Length == 0 || x.Title.Contains(query, StringComparison.CurrentCultureIgnoreCase) || x.Artist.Contains(query, StringComparison.CurrentCultureIgnoreCase))
            .Where(x => genre.Length == 0 || x.Genre.Contains(genre, StringComparison.CurrentCultureIgnoreCase))
            .OrderBy(x => x.Rank)) Rows.Add(new(row));
        var artists = Rows.Select(x => x.Artist).Distinct(StringComparer.CurrentCultureIgnoreCase).Count();
        var up = Rows.Count(x => x.Item.PreviousRank is { } old && old > x.Rank);
        var down = Rows.Count(x => x.Item.PreviousRank is { } old && old < x.Rank);
        var unknown = Rows.Count(x => x.Item.PreviousRank is null);
        Summary = $"{Rows.Count} bài đang hiển thị / {snapshot.Rows.Count} bài nguồn · {artists} nghệ sĩ · tăng {up} · giảm {down} · chưa so sánh {unknown}. " +
            "Không suy ra lượt nghe toàn cầu từ hạng hoặc chỉ số của nguồn khác.";
    }

    [RelayCommand] private void OpenSource()
    {
        var url = _snapshot?.SourceUrl ?? MusicChartsCatalog.SourceUrl(Filter());
        if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme == Uri.UriSchemeHttps) shell.OpenUrl(url);
        else dialogs.Error("Liên kết nguồn phải dùng HTTPS.");
    }

    [RelayCommand] private void OpenSong()
    {
        if (Selected is not { } row) return;
        if (Uri.TryCreate(row.Item.Url, UriKind.Absolute, out var uri) && uri.Scheme == Uri.UriSchemeHttps) shell.OpenUrl(row.Item.Url);
        else dialogs.Error("Liên kết bài hát phải dùng HTTPS.");
    }

    [RelayCommand]
    private async Task ImportAsync()
    {
        var path = dialogs.OpenFile("Nhập bảng xếp hạng", "CSV (*.csv)|*.csv");
        if (path is null) return;
        if (ImportDate is not { } date) { dialogs.Error("Chọn ngày của bảng xếp hạng."); return; }
        if (!Uri.TryCreate(ImportSourceUrl.Trim(), UriKind.Absolute, out var uri) || uri.Scheme != Uri.UriSchemeHttps)
        { dialogs.Error("Nhập liên kết HTTPS của nguồn bảng xếp hạng."); return; }
        var filter = Filter();
        IsBusy = true;
        try
        {
            var snapshot = await service.ImportAsync(path, filter, DateOnly.FromDateTime(date), uri.AbsoluteUri, _scope.Token);
            if (filter != Filter()) return;
            ApplySnapshot(snapshot);
            await ReadHistoryAsync(filter, _scope.Token);
            dialogs.Info("Đã nhập", $"{snapshot.Rows.Count} bài từ CSV.");
        }
        catch (Exception ex) when (ex is ArgumentException or FormatException or ProviderException or JsonException or InvalidDataException or IOException or UnauthorizedAccessException)
        { dialogs.Error(ex.Message); }
        finally { IsBusy = false; }
    }

    [RelayCommand]
    private async Task ExportAsync()
    {
        if (_snapshot is not { } snapshot || Rows.Count == 0) { Status = "Chưa có bài hát để xuất."; return; }
        var rows = Rows.ToArray();
        var path = dialogs.SaveFile("Xuất bảng xếp hạng nhạc", "CSV (*.csv)|*.csv|Excel (*.xlsx)|*.xlsx", $"bang-xep-hang-nhac-{DateTime.Now:yyyyMMdd-HHmm}.csv");
        if (path is null) return;
        try
        {
            await exporter.ExportTableAsync(["Hạng", "Bài hát", "Nghệ sĩ", "Thể loại", "Loại chỉ số", "Giá trị", "Hạng kỳ trước", "Biến động", "Nền tảng", "Quốc gia", "Kỳ", "Ngày bảng", "Nguồn", "Lấy lúc (UTC)", "Liên kết bài"],
                rows.Select(r => (IReadOnlyList<string>)[r.Rank.ToString(), r.Title, r.Artist, r.Item.Genre, r.Item.MetricKind,
                    r.Item.MetricValue?.ToString(CultureInfo.InvariantCulture) ?? "", r.Item.PreviousRank?.ToString() ?? "", r.Change,
                    snapshot.Filter.Platform, snapshot.Filter.Country, snapshot.Filter.Period, snapshot.ChartDate?.ToString("O") ?? "",
                    snapshot.SourceUrl, snapshot.FetchedAt.ToString("O"), r.Item.Url]).ToArray(), path, "Bảng xếp hạng nhạc");
            dialogs.Info("Đã xuất", $"{rows.Length} bài → {path}");
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { dialogs.Error(ex.Message); }
    }

    public void Stop() { FetchCommand.Cancel(); RefreshCommand.Cancel(); }
}
