using System.Collections.ObjectModel;
using System.Globalization;
using SuperMOOO.App.Controls;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Social.Crawlers;
using SuperMOOO.Social.Listening;
using SuperMOOO.Social.Platforms;
using SuperMOOO.Social.Reports;

namespace SuperMOOO.App.Features.S26;

public sealed record KeywordAnalysisRow(int Rank, KeywordQueryRow Item)
{
    public string Query => Item.Query;
    public int Score => Item.Interest ?? 0;
    public bool HasScore => Item.Interest.HasValue;
    public string Interest => Item.Interest?.ToString(CultureInfo.CurrentCulture) ?? "—";
    public string Change => Item.Breakout ? "Đột phá" : Item.Growth?.ToString("+0.##;-0.##;0", CultureInfo.CurrentCulture) is { } s ? s + "%" : "—";
}

[Service(ServiceLifetime.Transient)]
public sealed partial class KeywordAnalysisViewModel(KeywordAnalysisService service, ReportExporter exporter, ShellService shell, IDialogService dialogs, ISettingsStore settings) : ObservableObject
{
    private const string FilterSection = "viral.filter.keywords";
    private KeywordAnalysisResult? _result;
    public IReadOnlyList<string> Platforms { get; } = PlatformRegistry.All.Where(p => p.Domains.Count > 0).Select(p => p.Id).ToArray();
    public IReadOnlyList<RegionOption> Regions { get; } = [new("", "Toàn thế giới"), .. TrendCatalog.RegionNames.Select(p => new RegionOption(p.Key, p.Value))];
    public IReadOnlyList<KeywordFilterOption> Periods => KeywordAnalysisCatalog.Periods;
    public IReadOnlyList<KeywordFilterOption> Categories => KeywordAnalysisCatalog.Categories;
    public IReadOnlyList<string> Rankings { get; } = ["Phổ biến nhất", "Tăng nhanh"];
    public ObservableCollection<KeywordAnalysisRow> Rows { get; } = [];

    [ObservableProperty, NotifyPropertyChangedFor(nameof(IsSupported), nameof(Hint)), NotifyCanExecuteChangedFor(nameof(FetchCommand), nameof(RefreshCommand))]
    public partial string Platform { get; set; } = PlatformRegistry.All.Any(p => p.Domains.Count > 0 && p.Id == settings.Get<ViralFilterSettings>(FilterSection).Platform) ? settings.Get<ViralFilterSettings>(FilterSection).Platform! : "youtube";
    [ObservableProperty] public partial string Keyword { get; set; } = "";
    [ObservableProperty] public partial string Region { get; set; } = settings.Get<ViralFilterSettings>(FilterSection).Region is not null && (settings.Get<ViralFilterSettings>(FilterSection).Region == "" || TrendCatalog.RegionNames.ContainsKey(settings.Get<ViralFilterSettings>(FilterSection).Region!)) ? settings.Get<ViralFilterSettings>(FilterSection).Region : "VN";
    [ObservableProperty] public partial string Period { get; set; } = KeywordAnalysisCatalog.Periods.Any(x => x.Value == settings.Get<ViralFilterSettings>(FilterSection).Period) ? settings.Get<ViralFilterSettings>(FilterSection).Period! : "now 1-d";
    [ObservableProperty] public partial string Category { get; set; } = "0";
    [ObservableProperty] public partial string Ranking { get; set; } = "Phổ biến nhất";
    [ObservableProperty] public partial string Status { get; set; } = "Nhập từ khoá rồi bấm Phân tích.";
    [ObservableProperty] public partial KeywordAnalysisRow? Selected { get; set; }
    [ObservableProperty, NotifyPropertyChangedFor(nameof(CanEdit)), NotifyCanExecuteChangedFor(nameof(FetchCommand), nameof(RefreshCommand))]
    public partial bool IsBusy { get; set; }
    public bool CanEdit => !IsBusy;
    public bool IsSupported => KeywordAnalysisCatalog.Supported(Platform);
    public string Hint => KeywordAnalysisCatalog.Hint(Platform);
    private bool CanFetch() => IsSupported && !IsBusy;
    private KeywordFilter Filter() => new(Platform, Keyword.Trim(), Region, Period, int.TryParse(Category, out var category) ? category : -1);
    partial void OnPlatformChanged(string value) { Clear(); SaveFilter(); }
    partial void OnKeywordChanged(string value) => Clear();
    partial void OnRegionChanged(string value) { Clear(); SaveFilter(); }
    partial void OnPeriodChanged(string value) { Clear(); SaveFilter(); }
    partial void OnCategoryChanged(string value) => Clear();
    partial void OnRankingChanged(string value) => ShowRows();
    private void SaveFilter() => _ = settings.SetAsync(FilterSection, new ViralFilterSettings { Platform = Platform, Region = Region, Period = Period });

    private void Clear()
    {
        _result = null;
        Rows.Clear();
        Selected = null;
        Status = IsSupported ? "Nhập từ khoá rồi bấm Phân tích." : Hint;
    }

    [RelayCommand(CanExecute = nameof(CanFetch), IncludeCancelCommand = true)]
    private Task FetchAsync(CancellationToken ct) => LoadAsync(false, ct);
    [RelayCommand(CanExecute = nameof(CanFetch), IncludeCancelCommand = true)]
    private Task RefreshAsync(CancellationToken ct) => LoadAsync(true, ct);

    private async Task LoadAsync(bool refresh, CancellationToken ct)
    {
        var filter = Filter();
        Clear();
        IsBusy = true;
        Status = "Đang lấy truy vấn liên quan từ Google Trends…";
        try
        {
            var result = await service.GetAsync(filter, refresh, ct);
            if (Filter() != filter || ct.IsCancellationRequested) return;
            _result = result;
            ShowRows();
            Status = $"Google Trends · Tìm kiếm YouTube · {result.FetchedAt.ToLocalTime():dd/MM/yyyy HH:mm} (giờ máy)" + (result.FromCache ? " · Bộ nhớ đệm 30 phút" : "");
            if (result.Top.Count + result.Rising.Count == 0) Status += " · Nguồn chưa có đủ dữ liệu cho bộ lọc này.";
            dialogs.Info("Đã phân tích", $"{result.Top.Count} truy vấn phổ biến, {result.Rising.Count} truy vấn tăng nhanh.");
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested) { Status = "Đã dừng phân tích."; }
        catch (Exception ex) when (ex is ProviderException or ArgumentException or NotSupportedException)
        {
            Status = "Chưa lấy được dữ liệu. Có thể mở trang nguồn để xem trực tiếp.";
            dialogs.Error(ex is ProviderException { Kind: ProviderErrorKind.RateLimited or ProviderErrorKind.Forbidden }
                ? "Google Trends đang giới hạn hoặc từ chối truy cập. Hãy thử lại sau hoặc bấm Mở nguồn. App không thay thế bằng số liệu ước tính."
                : ex.Message);
        }
        finally { IsBusy = false; }
    }

    private void ShowRows()
    {
        Selected = null;
        var items = _result is null ? [] : Ranking == Rankings[1] ? _result.Rising : _result.Top;
        Rows.Sync([.. items.Select((item, index) => new KeywordAnalysisRow(index + 1, item))], r => r.Item.Query, r => r);
    }

    [RelayCommand] private void OpenSource() => shell.OpenUrl(KeywordAnalysisCatalog.SourceUrl(Filter()));
    [RelayCommand] private void OpenQuery()
    {
        if (Selected is { } row && _result is { } result) shell.OpenUrl(KeywordAnalysisCatalog.SourceUrl(result.Filter with { Keyword = row.Query }));
    }
    [RelayCommand] private async Task ExportAsync()
    {
        if (_result is not { } result || Rows.Count == 0) { Status = "Chưa có kết quả để xuất."; return; }
        var rows = Rows.ToArray();
        var path = dialogs.SaveFile("Xuất phân tích từ khoá", "CSV (*.csv)|*.csv|Excel (*.xlsx)|*.xlsx", $"tu-khoa-{DateTime.Now:yyyyMMdd-HHmm}.csv");
        if (path is null) return;
        try
        {
            await exporter.ExportTableAsync(["Hạng", "Truy vấn", "Mức quan tâm (0–100)", "Tăng trưởng", "Nền tảng", "Từ khoá gốc", "Khu vực", "Thời gian", "Danh mục", "Nguồn", "Lấy lúc (UTC)"],
                rows.Select(r => (IReadOnlyList<string>)[r.Rank.ToString(), r.Query, r.Interest, r.Change, result.Filter.Platform,
                    result.Filter.Keyword, result.Filter.Region, result.Filter.Period, result.Filter.Category.ToString(),
                    KeywordAnalysisCatalog.SourceUrl(result.Filter), result.FetchedAt.ToString("O")]).ToArray(), path, "Phân tích từ khoá");
            dialogs.Info("Đã xuất", $"{rows.Length} dòng → {path}");
        }
        catch (Exception ex) when (ex is System.IO.IOException or UnauthorizedAccessException) { dialogs.Error(ex.Message); }
    }
}
