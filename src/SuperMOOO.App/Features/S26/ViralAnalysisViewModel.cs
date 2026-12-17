using System.Collections.ObjectModel;
using System.ComponentModel;
using SuperMOOO.App.Controls;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Social.Comments;
using SuperMOOO.Social.Listening;

namespace SuperMOOO.App.Features.S26;

public sealed partial class ViralPeriodOption(ViralPeriod period) : ObservableObject
{
    public ViralPeriod Period => period;
    public string Label => ViralCatalog.Label(period);

    [ObservableProperty]
    public partial bool IsSelected { get; set; }
}

public sealed partial class ViralPlatformOption(string id) : ObservableObject
{
    public string Id => id;
    public string Label => Labels.Term(id);

    [ObservableProperty]
    public partial bool IsChecked { get; set; }

    [ObservableProperty]
    public partial bool IsSupported { get; set; } = true;

    [ObservableProperty]
    public partial string Hint { get; set; } = "";
}

public sealed record ViralVideoRow(ViralVideo Video)
{
    public string Platform => Labels.Term(Video.Platform);
    public string Title => Video.Item.Title ?? Video.Item.ExternalId;
    public string Channel => Video.Item.AuthorName ?? Video.Item.AuthorId ?? "";
    public long? Views => Video.Item.ViewCount;
    public DateTime? Published => Video.Item.PublishedAt?.LocalDateTime;
    public string? Url => Video.Item.Url;
}

public sealed record ViralHashtagRow(ViralHashtag Tag)
{
    public string Platform => Labels.Term(Tag.Platform);
    public int Rank => Tag.Rank;
    public string Name => Tag.Name;
    public long? Posts => Tag.Posts;
    public long? Views => Tag.Views;
    public string? Url => Tag.Url;
}

public sealed record ViralTopicRow(ViralTopic Topic)
{
    public string Keyword => (Topic.IsHashtag ? "#" : "") + Topic.Keyword;
    public int Videos => Topic.Videos;
    public long Views => Topic.Views;
}

/// <summary>S26: tab Tổng quan (top video/hashtag/nhạc/chủ đề theo kỳ) và tab Báo cáo Telegram (lịch gửi do ViralTelegramService chạy nền).</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class ViralAnalysisViewModel : ObservableObject
{
    private readonly ViralReportService _reports;
    private readonly ViralTelegramService _telegram;
    private readonly ISettingsStore _settings;
    private readonly ISecretStore _secrets;
    private readonly ShellService _shell;
    private readonly IDialogService _dialogs;
    private const string FilterSection = "viral.filter.overview";
    private CancellationTokenSource? _cts;

    public ViralAnalysisViewModel(ViralReportService reports, ViralTelegramService telegram, ISettingsStore settings, ISecretStore secrets, ShellService shell,
        IDialogService dialogs)
    {
        _reports = reports;
        _telegram = telegram;
        _settings = settings;
        _secrets = secrets;
        _shell = shell;
        _dialogs = dialogs;
        foreach (var region in TrendCatalog.RegionNames) Regions.Add(new RegionOption(region.Key, region.Value));
        var filter = settings.Get<ViralFilterSettings>(FilterSection);
        SelectedRegion = Regions.FirstOrDefault(r => r.Code.Equals(filter.Region, StringComparison.OrdinalIgnoreCase))
            ?? Regions.FirstOrDefault(r => r.Code == "VN") ?? Regions.FirstOrDefault();
        foreach (var platform in Platforms)
        {
            platform.IsChecked = filter.Platforms?.Contains(platform.Id, StringComparer.OrdinalIgnoreCase) ?? platform.Id is "youtube" or "tiktok";
            platform.PropertyChanged += (_, e) => { if (e.PropertyName == nameof(ViralPlatformOption.IsChecked)) SaveFilter(); };
        }
        var saved = Enum.TryParse<ViralPeriod>(filter.Period, out var savedPeriod) ? savedPeriod : ViralPeriod.Today;
        (Periods.FirstOrDefault(o => o.Period == saved) ?? Periods[0]).IsSelected = true;
        foreach (var option in Periods) option.PropertyChanged += OnPeriodChanged;
        UpdateSupport();
        _filterReady = true;

        var cfg = settings.Get<ViralTelegramSettings>(ViralTelegramService.Section);
        DailyReport = cfg.Daily;
        WeeklyReport = cfg.Weekly;
        MonthlyReport = cfg.Monthly;
        SendTime = cfg.Time;
        ReportTop = cfg.Top;
        ReportMusic = cfg.IncludeMusic;
        ReportSearches = cfg.IncludeSearches;
        ReportRegion = Regions.FirstOrDefault(r => r.Code.Equals(cfg.Region, StringComparison.OrdinalIgnoreCase)) ?? SelectedRegion;
        foreach (var id in ViralCatalog.Platforms)
            ReportPlatforms.Add(new ViralPlatformOption(id) { IsChecked = cfg.Platforms.Contains(id, StringComparer.OrdinalIgnoreCase) });
        TestPeriod = ReportPeriods[0];
    }

    // ---- Tổng quan ----

    public IReadOnlyList<ViralPeriodOption> Periods { get; } = [new(ViralPeriod.Today), new(ViralPeriod.Week), new(ViralPeriod.Month), new(ViralPeriod.Custom)];

    /// <summary>Báo cáo Telegram chỉ theo kỳ ngày/tuần/tháng.</summary>
    public IReadOnlyList<ViralPeriodOption> ReportPeriods { get; } = [new(ViralPeriod.Today), new(ViralPeriod.Week), new(ViralPeriod.Month)];
    public IReadOnlyList<ViralPlatformOption> Platforms { get; } = [.. ViralCatalog.Platforms.Select(p => new ViralPlatformOption(p))];
    public ObservableCollection<RegionOption> Regions { get; } = [];
    public ObservableCollection<ViralVideoRow> Videos { get; } = [];
    public ObservableCollection<ViralHashtagRow> Hashtags { get; } = [];
    public ObservableCollection<ViralTopicRow> Topics { get; } = [];
    public ObservableCollection<MusicChartRow> Songs { get; } = [];
    public ObservableCollection<TrendingSearch> Searches { get; } = [];
    public string MusicHint => ViralCatalog.MusicHint;
    public string SearchHint => ViralCatalog.Searches(Period).Hint;
    public bool SearchSupported => ViralCatalog.Searches(Period).Supported;
    public bool MusicSupported => ViralCatalog.Music(Period).Supported;
    public string MusicPeriodHint => ViralCatalog.Music(Period).Hint;
    public bool IsCustom => Period == ViralPeriod.Custom;
    public DateTime Today => DateTime.Today;

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(SearchHint), nameof(SearchSupported), nameof(MusicSupported), nameof(MusicPeriodHint), nameof(IsCustom))]
    public partial ViralPeriod Period { get; set; } = ViralPeriod.Today;

    [ObservableProperty]
    public partial RegionOption? SelectedRegion { get; set; }

    [ObservableProperty]
    public partial DateTime? FromDate { get; set; } = DateTime.Today.AddDays(-6);

    [ObservableProperty]
    public partial DateTime? ToDate { get; set; } = DateTime.Today;

    [ObservableProperty]
    public partial int Limit { get; set; } = 20;

    [ObservableProperty]
    public partial bool IncludeMusic { get; set; } = true;

    [ObservableProperty]
    public partial bool IncludeSearches { get; set; } = true;

    [ObservableProperty]
    public partial bool IsBusy { get; set; }

    [ObservableProperty]
    public partial string? Notes { get; set; }

    [ObservableProperty]
    public partial string? MusicSource { get; set; }

    [ObservableProperty]
    public partial string? Status { get; set; }

    private void OnPeriodChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName != nameof(ViralPeriodOption.IsSelected) || sender is not ViralPeriodOption { IsSelected: true } option) return;
        Period = option.Period;
        UpdateSupport();
        SaveFilter();
    }

    partial void OnSelectedRegionChanged(RegionOption? value) => SaveFilter();

    private bool _filterReady;

    private void SaveFilter()
    {
        if (_filterReady) _ = _settings.SetAsync(FilterSection, new ViralFilterSettings
    {
        Region = SelectedRegion?.Code, Period = Period.ToString(), Platforms = [.. Platforms.Where(p => p.IsChecked).Select(p => p.Id)]
        });
    }

    private void UpdateSupport()
    {
        foreach (var platform in Platforms)
        {
            platform.IsSupported = ViralCatalog.Supports(platform.Id, Period);
            platform.Hint = ViralCatalog.Hint(platform.Id, Period);
        }
    }

    [RelayCommand]
    private Task AnalyzeAsync() => RunAsync(false);

    [RelayCommand]
    private Task RefreshAsync() => RunAsync(true);

    private async Task RunAsync(bool refresh)
    {
        var platforms = Platforms.Where(p => p.IsChecked && p.IsSupported).Select(p => p.Id).ToList();
        if (platforms.Count == 0 && !(IncludeMusic && MusicSupported) && !(IncludeSearches && SearchSupported))
        {
            _dialogs.Error($"Chọn ít nhất một nền tảng hỗ trợ kỳ \"{ViralCatalog.Label(Period)}\" (rê chuột lên nền tảng để xem lý do).");
            return;
        }

        DateOnly? from = FromDate is { } f ? DateOnly.FromDateTime(f) : null, to = ToDate is { } t ? DateOnly.FromDateTime(t) : null;
        if (Period == ViralPeriod.Custom)
        {
            try
            {
                ViralCatalog.Range(from, to);
            }
            catch (ArgumentException ex)
            {
                _dialogs.Error(ex.Message);
                return;
            }
        }

        _cts?.Cancel();
        var cts = _cts = new CancellationTokenSource();
        IsBusy = true;
        Status = "Đang lấy dữ liệu…";
        try
        {
            var report = await _reports.BuildAsync(new ViralQuery(Period, SelectedRegion?.Code ?? "VN", platforms, Limit, IncludeMusic, IncludeSearches, from, to), refresh, cts.Token);
            Show(report);
        }
        catch (OperationCanceledException) when (cts.IsCancellationRequested)
        {
            // đã có lượt phân tích mới thay thế
        }
        catch (ArgumentException ex)
        {
            Status = null;
            _dialogs.Error(ex.Message);
        }
        finally
        {
            if (_cts == cts) IsBusy = false;
        }
    }

    private void Show(ViralReport report)
    {
        Videos.Clear();
        Hashtags.Clear();
        Topics.Clear();
        Songs.Clear();
        Searches.Clear();
        foreach (var video in report.Videos) Videos.Add(new ViralVideoRow(video));
        foreach (var tag in report.Hashtags) Hashtags.Add(new ViralHashtagRow(tag));
        foreach (var topic in report.Topics) Topics.Add(new ViralTopicRow(topic));
        foreach (var song in report.Music) Songs.Add(song);
        foreach (var search in report.Searches) Searches.Add(search);
        MusicSource = report.MusicSource;
        Notes = report.Notes.Count == 0 ? null : string.Join(Environment.NewLine, report.Notes.Select(n => $"{(n.IsError ? "Lỗi " : "")}{Labels.Term(n.Platform)}: {n.Message}"));
        Status = $"{ViralCatalog.Label(report.Query)} · {Videos.Count} video, {Hashtags.Count} hashtag, {Topics.Count} chủ đề, {Searches.Count} tìm kiếm, {Songs.Count} bài nhạc · "
                 + $"lấy lúc {report.FetchedAt.ToLocalTime():HH:mm} (nguồn giữ 30 phút, bấm làm mới để lấy lại)";
    }

    [RelayCommand]
    private void OpenLink(object? row)
    {
        var url = row switch
        {
            ViralVideoRow v => v.Url,
            ViralHashtagRow h => h.Url,
            MusicChartRow s => s.Url,
            TrendingSearch t => t.Url,
            _ => null
        };
        if (string.IsNullOrWhiteSpace(url)) return;
        try
        {
            _shell.OpenUrl(url);
        }
        catch (ArgumentException ex)
        {
            _dialogs.Error(ex.Message);
        }
    }

    // ---- Báo cáo Telegram ----

    public ObservableCollection<ViralPlatformOption> ReportPlatforms { get; } = [];

    [ObservableProperty]
    public partial bool DailyReport { get; set; }

    [ObservableProperty]
    public partial bool WeeklyReport { get; set; }

    [ObservableProperty]
    public partial bool MonthlyReport { get; set; }

    [ObservableProperty]
    public partial string SendTime { get; set; } = "08:00";

    [ObservableProperty]
    public partial RegionOption? ReportRegion { get; set; }

    [ObservableProperty]
    public partial int ReportTop { get; set; } = 10;

    [ObservableProperty]
    public partial bool ReportMusic { get; set; } = true;

    [ObservableProperty]
    public partial bool ReportSearches { get; set; } = true;

    [ObservableProperty]
    public partial ViralPeriodOption? TestPeriod { get; set; }

    [ObservableProperty]
    public partial string TelegramChatId { get; set; } = "";

    /// <summary>Không nạp token đã lưu lên màn hình; để trống khi lưu nghĩa là giữ token cũ.</summary>
    [ObservableProperty]
    public partial string TelegramBotToken { get; set; } = "";

    [ObservableProperty]
    public partial string TokenPlaceholder { get; set; } = "123456:ABC-DEF...";

    [ObservableProperty]
    public partial bool IsSending { get; set; }

    [ObservableProperty]
    public partial string? TelegramStatus { get; set; }

    public async Task LoadAsync()
    {
        TelegramChatId = _settings.Get<TelegramSettings>("notify.telegram").ChatId ?? "";
        TokenPlaceholder = string.IsNullOrWhiteSpace(await _secrets.GetAsync(TelegramNotifier.TokenKey))
            ? "123456:ABC-DEF..."
            : "Đã lưu token (để trống nếu giữ nguyên)";
    }

    private ViralTelegramSettings? CurrentSettings()
    {
        if (!TimeSpan.TryParseExact(SendTime.Trim(), [@"h\:mm", @"hh\:mm"], System.Globalization.CultureInfo.InvariantCulture, out var time) || time >= TimeSpan.FromDays(1))
        {
            _dialogs.Error("Giờ gửi dạng HH:mm (giờ máy), ví dụ 08:00.");
            return null;
        }

        var platforms = ReportPlatforms.Where(p => p.IsChecked).Select(p => p.Id).ToList();
        if (platforms.Count == 0 && !ReportMusic && !ReportSearches)
        {
            _dialogs.Error("Chọn ít nhất một nền tảng, hoặc bật bảng nhạc / top tìm kiếm cho báo cáo.");
            return null;
        }

        return new ViralTelegramSettings
        {
            Daily = DailyReport, Weekly = WeeklyReport, Monthly = MonthlyReport, Time = time.ToString(@"hh\:mm"), Platforms = platforms,
            Region = ReportRegion?.Code ?? "VN", Top = Math.Clamp(ReportTop, 1, 30), IncludeMusic = ReportMusic,
            IncludeSearches = ReportSearches
        };
    }

    private async Task<bool> SaveAsync()
    {
        if (CurrentSettings() is not { } cfg) return false;
        await _settings.SetAsync(ViralTelegramService.Section, cfg);
        SendTime = cfg.Time;
        ReportTop = cfg.Top;

        // Chat id và token dùng chung khoá với S08 (Reup tự động).
        var telegram = _settings.Get<TelegramSettings>("notify.telegram");
        telegram.ChatId = TelegramChatId.Trim();
        await _settings.SetAsync("notify.telegram", telegram);
        if (!string.IsNullOrWhiteSpace(TelegramBotToken))
        {
            await _secrets.SetAsync(TelegramNotifier.TokenKey, TelegramBotToken.Trim());
            TelegramBotToken = "";
            TokenPlaceholder = "Đã lưu token (để trống nếu giữ nguyên)";
        }

        return true;
    }

    [RelayCommand]
    private async Task SaveTelegramAsync()
    {
        if (!await SaveAsync()) return;
        var on = new[] { (DailyReport, "hằng ngày"), (WeeklyReport, "thứ Hai"), (MonthlyReport, "ngày 1") }.Where(x => x.Item1).Select(x => x.Item2).ToList();
        TelegramStatus = on.Count == 0 ? "Đã lưu. Chưa bật lịch gửi nào." : $"Đã lưu. Gửi {string.Join(", ", on)} lúc {SendTime} (giờ máy) khi app đang mở.";
        _dialogs.Info("Báo cáo Telegram", TelegramStatus);
    }

    [RelayCommand]
    private async Task SendTestAsync()
    {
        if (!await SaveAsync() || CurrentSettings() is not { } cfg) return;
        IsSending = true;
        TelegramStatus = "Đang lấy dữ liệu và gửi…";
        try
        {
            if (!await _telegram.SendNowAsync(cfg, TestPeriod?.Period ?? ViralPeriod.Today, CancellationToken.None))
            {
                TelegramStatus = null;
                _dialogs.Error("Chưa cấu hình Telegram: nhập Chat ID và Bot Token rồi thử lại.");
                return;
            }

            TelegramStatus = $"Đã gửi báo cáo {ViralCatalog.Label(TestPeriod?.Period ?? ViralPeriod.Today).ToLowerInvariant()} lúc {DateTime.Now:HH:mm}.";
            _dialogs.Info("Telegram", "Đã gửi báo cáo thử. Kiểm tra Telegram của bạn.");
        }
        catch (Exception ex) when (ex is ProviderException or ArgumentException or InvalidOperationException or System.IO.IOException)
        {
            TelegramStatus = null;
            _dialogs.Error("Không gửi được báo cáo Telegram: " + ex.Message);
        }
        finally
        {
            IsSending = false;
        }
    }
}
