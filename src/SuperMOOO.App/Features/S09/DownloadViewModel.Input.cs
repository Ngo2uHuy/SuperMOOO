using System.Globalization;
using System.Text.RegularExpressions;
using SuperMOOO.Social.Crawlers;
using SuperMOOO.Social.Download;
using SuperMOOO.Social.Platforms;

namespace SuperMOOO.App.Features.S09;

public sealed partial class DownloadViewModel
{
    private const string CookieNote = " Nền tảng này thường cần cookie: nhập ở Cài đặt > Nền tảng.";
    private const string AutoHint = "Tự nhận nền tảng theo link. Từ khoá sẽ tìm trên YouTube, #hashtag quét trên TikTok; chọn nền tảng để đổi.";

    // Gợi ý định dạng link và nhu cầu cookie theo nền tảng (kể cả nền tảng chỉ tải được qua yt-dlp).
    private static readonly Dictionary<string, (string Hint, bool Cookie)> PlatformHints = new()
    {
        ["douyin"] = ("Link dạng douyin.com/video/… hoặc v.douyin.com/… (link chia sẻ).", true),
        ["bilibili"] = ("Link dạng bilibili.com/video/BV… hoặc b23.tv/…; link danh sách/series sẽ được liệt kê từng tập. Quét kênh dùng space.bilibili.com/….", true),
        ["kuaishou"] = ("Link dạng kuaishou.com/short-video/… hoặc v.kuaishou.com/…; yt-dlp có thể chưa hỗ trợ đủ nền tảng này.", true),
        ["weibo"] = ("Link dạng weibo.com/tv/show/… hoặc bài viết có video; hồ sơ dạng weibo.com/u/….", true),
        ["toutiao"] = ("Link dạng ixigua.com/… hoặc toutiao.com/video/….", false),
        ["mgtv"] = ("Link dạng mgtv.com/b/…/….html; chỉ tải được nội dung xem miễn phí, công khai.", false),
        ["acfun"] = ("Link dạng acfun.cn/v/ac….", false),
        ["hongguo"] = ("Dán link hongguoduanju.com/detail?series_id=…; app liệt kê tập có video công khai trên web. Chưa hỗ trợ tập chỉ mở trong ứng dụng.", false),
        ["youtube"] = ("Link video, Shorts, playlist hoặc kênh (youtube.com/@tênkênh). Gõ từ khoá để tìm kiếm.", false),
        ["tiktok"] = ("Link dạng tiktok.com/@kênh/video/… hoặc vm.tiktok.com/…; tiktok.com/@kênh để quét kênh.", true),
        ["facebook"] = ("Link dạng facebook.com/watch/?v=…, /reel/… hoặc fb.watch/…. Chỉ đọc được link video/reel cụ thể, không đọc trang.", true),
        ["instagram"] = ("Link dạng instagram.com/reel/… hoặc /p/…; hồ sơ dạng instagram.com/tênkênh (cần cookie).", true),
        ["xiaohongshu"] = ("Khám phá và hồ sơ thường chuyển sang trang đăng nhập: lưu cookie xiaohongshu.com.", true),
        ["reelshort"] = ("Dán link phim (/movie/…) để liệt kê tập hoặc link tập công khai. Không tải tập khoá/trả phí.", false),
        ["plex"] = ("Thư viện Plex Media Server cá nhân có quyền tải. Lưu địa chỉ server ở dưới; nhập token tại Cài đặt > Nền tảng > Plex. Không hỗ trợ phim của dịch vụ plex.tv.", false)
    };

    private string _categoryPlatform = "\0";
    private bool _replacePending;

    public IReadOnlyList<PlatformChoice> Platforms { get; } =
    [
        new("", "Tự nhận theo link"),
        .. PlatformRegistry.All.Where(p => p.Supports.Count > 0 || p.Id is "hongguo" or "reelshort" or "plex").Select(p => new PlatformChoice(p.Id, p.Name))
    ];

    public IReadOnlyList<KindChoice> Kinds { get; } =
    [
        new(InputKind.Auto, "Tự động", "Link: tự chọn video, playlist hoặc kênh. Chữ thường: tìm kiếm. Bắt đầu bằng #: hashtag."),
        new(InputKind.Video, "Video / playlist", "Mỗi dòng là liên kết video hoặc danh sách tập/playlist."),
        new(InputKind.Channel, "Kênh / hồ sơ", "Quét các video của kênh hoặc hồ sơ (liên kết hoặc @tên)."),
        new(InputKind.Search, "Tìm kiếm", "Mỗi dòng là một từ khoá tìm trên nền tảng đang chọn."),
        new(InputKind.Hashtag, "Hashtag", "Mỗi dòng là một hashtag."),
        new(InputKind.Trending, "Xu hướng / khám phá", "Bảng xu hướng hoặc khám phá theo chuyên mục; ô nhập không bắt buộc.")
    ];

    public IReadOnlyList<CatalogSortOption> SortOptions { get; } =
    [
        new("default", "Mặc định"), new("latest", "Mới nhất"),
        new("oldest", "Cũ nhất"), new("popular", "Phổ biến nhất")
    ];

    public IReadOnlyList<ContentTypeOption> ContentTypes { get; } =
    [
        new("videos", "Video thông thường"), new("shorts", "Shorts (video ngắn)"), new("streams", "Livestream (phát trực tiếp)")
    ];

    [ObservableProperty]
    public partial string UrlsText { get; set; } = "";

    [ObservableProperty]
    public partial PlatformChoice? SelectedPlatform { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(ShowCategory))]
    public partial KindChoice? SelectedKind { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(ShowCategory))]
    public partial IReadOnlyList<CategoryOption> Categories { get; set; } = [];

    [ObservableProperty]
    public partial string? SelectedCategory { get; set; } = "all";

    public bool ShowCategory => SelectedKind?.Kind == InputKind.Trending && Categories.Count > 0;

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(FilterSummary))]
    public partial DateTime? DateFrom { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(FilterSummary))]
    public partial DateTime? DateTo { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(FilterSummary))]
    public partial string SortBy { get; set; } = "default";

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(FilterSummary))]
    public partial int MaxItems { get; set; } = 50;

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(FilterSummary))]
    public partial string ContentType { get; set; } = "videos";

    [ObservableProperty]
    public partial int MaxComments { get; set; } = 5000;

    [ObservableProperty]
    public partial bool KeepOld { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(FilterSummary))]
    public partial bool ShowContentType { get; set; }

    [ObservableProperty]
    public partial bool IsPlex { get; set; }

    [ObservableProperty]
    public partial string PlexServerUrl { get; set; } = "http://127.0.0.1:32400";

    [ObservableProperty]
    public partial string PlatformHint { get; set; } = AutoHint;

    [ObservableProperty]
    public partial string KindWarning { get; set; } = "";

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(FetchCommand), nameof(CancelCommand), nameof(GetCommentsCommand), nameof(GetCommentsRowCommand))]
    public partial bool IsRunning { get; set; }

    [ObservableProperty]
    public partial string? Status { get; set; }

    [ObservableProperty]
    public partial double RunProgress { get; set; }

    [ObservableProperty]
    public partial string SummaryText { get; set; } = "";

    public string FilterSummary
    {
        get
        {
            var parts = new List<string>();
            if (DateFrom is { } from) parts.Add($"từ {from:dd/MM/yyyy}");
            if (DateTo is { } to) parts.Add($"đến {to:dd/MM/yyyy}");
            if (SortBy != "default") parts.Add(SortOptions.FirstOrDefault(o => o.Value == SortBy)?.Label ?? SortBy);
            if (ShowContentType && ContentType != "videos") parts.Add(ContentTypes.FirstOrDefault(o => o.Value == ContentType)?.Label ?? ContentType);
            parts.Add($"tối đa {MaxItems} mục");
            return "Bộ lọc & số lượng · " + string.Join(" · ", parts);
        }
    }

    private bool HasCatalogFilter => DateFrom is not null || DateTo is not null || SortBy != "default";

    partial void OnUrlsTextChanged(string value) => RefreshInputState();
    partial void OnSelectedPlatformChanged(PlatformChoice? value) => RefreshInputState();
    partial void OnSelectedKindChanged(KindChoice? value) => RefreshInputState();
    partial void OnIsRunningChanged(bool value) => RefreshInputState();

    private string[] Lines() => UrlsText.Split(['\n', '\r'], StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries)
        .Distinct(StringComparer.OrdinalIgnoreCase).ToArray();

    private static bool TryUrl(string text, out string url)
    {
        url = text;
        if (Uri.TryCreate(text, UriKind.Absolute, out var uri)) return uri.Scheme is "http" or "https";
        // Dán thiếu http(s):// nhưng đúng tên miền nền tảng đã biết (vd. youtube.com/@kênh).
        if (!text.Contains(' ') && text.Contains('/') && PlatformDetector.Detect(text) is not null)
        {
            url = "https://" + text.TrimStart('/');
            return true;
        }

        return false;
    }

    private enum UrlClass { Video, Catalog, Channel }

    private static UrlClass Classify(string url)
    {
        if (PlexSource.Handles(url) || ReelShortSource.Handles(url) || HongguoSource.Handles(url)) return UrlClass.Catalog;
        var uri = new Uri(url);
        var path = uri.AbsolutePath.TrimEnd('/');
        return PlatformDetector.Detect(url) switch
        {
            "youtube" => path.StartsWith("/playlist", StringComparison.Ordinal) ? UrlClass.Catalog
                : Regex.IsMatch(path, @"^/(@[^/]+|(channel|c|user)/[^/]+)(/(videos|shorts|streams|featured))?$") ? UrlClass.Channel : UrlClass.Video,
            "tiktok" => Regex.IsMatch(path, @"^/@[\w.-]+$") ? UrlClass.Channel : UrlClass.Video,
            "instagram" => Regex.IsMatch(path, @"^/[\w.]+$") ? UrlClass.Channel : UrlClass.Video,
            "douyin" => path.StartsWith("/user/", StringComparison.Ordinal) ? UrlClass.Channel : UrlClass.Video,
            "bilibili" => uri.Host.StartsWith("space.", StringComparison.OrdinalIgnoreCase) ? UrlClass.Channel
                : path.StartsWith("/list/", StringComparison.Ordinal) || path.StartsWith("/medialist/", StringComparison.Ordinal) ? UrlClass.Catalog : UrlClass.Video,
            "weibo" => Regex.IsMatch(path, @"^/(u/)?\d+$") ? UrlClass.Channel : UrlClass.Video,
            "xiaohongshu" => path.StartsWith("/user/profile/", StringComparison.Ordinal) ? UrlClass.Channel : UrlClass.Video,
            _ => UrlClass.Video
        };
    }

    // Id dùng để chọn gợi ý/chuyên mục; gồm cả nền tảng chỉ có gợi ý (toutiao, mgtv, acfun) và nguồn đặc biệt.
    private static string HintPlatform(string url)
    {
        if (PlexSource.Handles(url)) return "plex";
        if (ReelShortSource.Handles(url)) return "reelshort";
        if (HongguoSource.Handles(url)) return "hongguo";
        if (PlatformDetector.Detect(url) is { } id) return id;
        var host = new Uri(url).Host.ToLowerInvariant();
        if (host.EndsWith("ixigua.com") || host.EndsWith("toutiao.com")) return "toutiao";
        if (host.EndsWith("mgtv.com")) return "mgtv";
        return host.EndsWith("acfun.cn") ? "acfun" : "";
    }

    private string DetectedPlatform()
    {
        if (SelectedPlatform is { Id.Length: > 0 } chosen) return chosen.Id;
        return Lines().FirstOrDefault() is { } first && TryUrl(first, out var url) ? HintPlatform(url) : "";
    }

    private bool Supported(string? platform, params CrawlKind[] kinds) =>
        crawl.Crawlers.FirstOrDefault(c => c.Platform == platform)?.Supports.Overlaps(kinds) == true;

    private static string NameOf(string platform) => PlatformRegistry.Find(platform)?.Name ?? platform;

    private void RefreshInputState()
    {
        var platform = DetectedPlatform();
        IsPlex = platform == "plex";
        ShowContentType = platform == "youtube";

        if (platform != _categoryPlatform)
        {
            _categoryPlatform = platform;
            Categories = PlatformCategories.For(platform);
            if (Categories.All(c => c.Key != SelectedCategory)) SelectedCategory = PlatformCategories.All.Key;
        }

        PlatformHint = PlatformHints.TryGetValue(platform, out var hint) ? hint.Hint + (hint.Cookie ? CookieNote : "") : AutoHint;
        KindWarning = ComputeWarning(platform) ?? "";
        OnPropertyChanged(nameof(FilterSummary));
        FetchCommand.NotifyCanExecuteChanged();
    }

    private string? ComputeWarning(string platform)
    {
        var kind = SelectedKind?.Kind ?? InputKind.Auto;
        var first = Lines().FirstOrDefault();
        if (kind == InputKind.Auto && first is not null && !TryUrl(first, out _)) kind = first.StartsWith('#') ? InputKind.Hashtag : InputKind.Search;
        var chosen = SelectedPlatform?.Id is { Length: > 0 } id ? id : null;
        switch (kind)
        {
            case InputKind.Channel when platform.Length > 0 && !Supported(platform, CrawlKind.Channel, CrawlKind.Profile):
                return $"{NameOf(platform)} chưa hỗ trợ quét kênh / hồ sơ; dán liên kết video hoặc chọn loại khác.";
            case InputKind.Search:
            {
                var p = chosen ?? "youtube";
                return Supported(p, CrawlKind.Search) || VideoCatalogService.CanSearch(p) ? null : $"{NameOf(p)} chưa hỗ trợ tìm kiếm theo từ khoá.";
            }
            case InputKind.Hashtag:
            {
                var p = chosen ?? "tiktok";
                return Supported(p, CrawlKind.Hashtag) ? null : $"{NameOf(p)} chưa hỗ trợ quét hashtag.";
            }
            case InputKind.Trending when platform.Length == 0:
                return "Chọn nền tảng cụ thể cho Xu hướng / khám phá.";
            case InputKind.Trending when platform == "youtube":
                return first is null ? "YouTube không có bảng xu hướng chung: nhập từ khoá." : null;
            case InputKind.Trending when !Supported(platform, CrawlKind.Explore, CrawlKind.Trending):
                return $"{NameOf(platform)} chưa hỗ trợ xu hướng / khám phá.";
            default:
                return null;
        }
    }

    private bool CanFetch() => !IsRunning && KindWarning.Length == 0 && (SelectedKind?.Kind == InputKind.Trending || Lines().Length > 0);

    private bool CanCancel() => IsRunning;

    [RelayCommand(CanExecute = nameof(CanCancel))]
    private void Cancel() => _run?.Cancel();

    private enum StepKind { Single, Catalog, Channel, Search, Hashtag, Discover }

    private sealed record Step(StepKind Kind, string Target, string? Platform, string? Error = null);

    private List<Step> BuildSteps(string[] lines)
    {
        var kind = SelectedKind?.Kind ?? InputKind.Auto;
        var chosen = SelectedPlatform?.Id is { Length: > 0 } id ? id : null;
        if (kind == InputKind.Trending)
        {
            var platform = chosen ?? (lines.FirstOrDefault() is { } l0 && TryUrl(l0, out var u0) ? PlatformDetector.Detect(u0) : null)
                ?? throw new ArgumentException("Chọn nền tảng cụ thể cho Xu hướng / khám phá.");
            return [new Step(StepKind.Discover, lines.FirstOrDefault() ?? "", platform)];
        }

        var steps = new List<Step>();
        foreach (var line in lines)
        {
            var isUrl = TryUrl(line, out var url);
            var effective = kind;
            if (kind == InputKind.Auto)
                effective = isUrl ? (Classify(url) == UrlClass.Channel ? InputKind.Channel : InputKind.Video) : line.StartsWith('#') ? InputKind.Hashtag : InputKind.Search;
            switch (effective)
            {
                case InputKind.Video when isUrl:
                    steps.Add(new Step(Classify(url) == UrlClass.Video ? StepKind.Single : StepKind.Catalog, url, chosen ?? PlatformDetector.Detect(url)));
                    break;
                case InputKind.Video:
                    steps.Add(new Step(StepKind.Single, line, null, "Không phải liên kết video."));
                    break;
                case InputKind.Channel:
                    steps.Add(isUrl && Classify(url) == UrlClass.Catalog
                        ? new Step(StepKind.Catalog, url, chosen ?? PlatformDetector.Detect(url))
                        : new Step(StepKind.Channel, isUrl ? url : line, chosen));
                    break;
                case InputKind.Search:
                    steps.Add(new Step(StepKind.Search, line, chosen ?? "youtube"));
                    break;
                default:
                    steps.Add(new Step(StepKind.Hashtag, line.TrimStart('#').Trim(), chosen ?? "tiktok"));
                    break;
            }
        }

        return steps;
    }

    private Dictionary<string, string> BuildFilters()
    {
        if (DateFrom is { } from && DateTo is { } to && from.Date > to.Date) throw new ArgumentException("Ngày bắt đầu phải trước hoặc bằng ngày kết thúc.");
        var filters = new Dictionary<string, string>
        {
            ["date_from"] = DateFrom?.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture) ?? "",
            ["date_to"] = DateTo?.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture) ?? "",
            ["sort_by"] = SortBy
        };
        ContentFilters.Validate(filters);
        return filters;
    }

    private Dictionary<string, string> ForPlatform(Dictionary<string, string> filters, string platform)
    {
        var result = new Dictionary<string, string>(filters);
        if (platform == "youtube") result["content_type"] = ContentType;
        return result;
    }

    [RelayCommand(CanExecute = nameof(CanFetch))]
    private async Task FetchAsync()
    {
        _run = new CancellationTokenSource();
        IsRunning = true;
        RunProgress = 0;
        Status = "Đang chuẩn bị…";
        try
        {
            var steps = BuildSteps(Lines());
            await RunStepsAsync(steps, BuildFilters(), _run.Token);
        }
        catch (OperationCanceledException)
        {
            SummaryText = "Đã huỷ; giữ các mục đã lấy được.";
            dialogs.Info("Lấy danh sách", SummaryText);
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException)
        {
            dialogs.Error(ex.Message);
        }
        finally
        {
            IsRunning = false;
            Status = null;
        }
    }

    private async Task RunStepsAsync(IReadOnlyList<Step> steps, Dictionary<string, string> filters, CancellationToken ct)
    {
        var max = Math.Clamp(MaxItems, 1, 500);
        var errors = new List<string>();
        var warnings = new List<string>();
        var singles = new List<ResultRow>();
        var added = 0;
        _replacePending = !KeepOld;
        for (var i = 0; i < steps.Count; i++)
        {
            ct.ThrowIfCancellationRequested();
            var step = steps[i];
            var start = (double)i / steps.Count;
            var span = 1.0 / steps.Count;
            Status = $"({i + 1}/{steps.Count}) {Short(step.Target)}";
            RunProgress = start * 100;
            var progress = new Progress<ProgressInfo>(p =>
            {
                if (p.Fraction >= 0) RunProgress = (start + span * Math.Clamp(p.Fraction, 0, 1)) * 100;
            });
            try
            {
                if (step.Error is not null) throw new ArgumentException(step.Error);
                var rows = await RunStepAsync(step, filters, max, progress, warnings, ct);
                var fresh = AddRows(rows);
                if (step.Kind == StepKind.Single) singles.AddRange(fresh);
                added += fresh.Count;
            }
            catch (OperationCanceledException)
            {
                throw;
            }
            catch (Exception ex)
            {
                errors.Add($"{Short(step.Target)}: {ex.Message}");
            }
        }

        RunProgress = 100;
        if (singles.Count > 0) _ = FillInfoAsync(singles, Background());
        SelectedTab = 0;
        SummaryText = added > 0 ? $"Đã thêm {added} mục mới · tổng {Rows.Count}" : "Không có mục mới (kiểm tra bộ lọc ngày hoặc nguồn đã có trong bảng).";
        if (warnings.Count > 0) SummaryText += " · " + string.Join(" ", warnings.Distinct());
        dialogs.Info("Lấy danh sách", SummaryText);
        if (errors.Count > 0)
            dialogs.Error(string.Join(Environment.NewLine, errors.Take(5)) + (errors.Count > 5 ? $"{Environment.NewLine}… và {errors.Count - 5} lỗi khác" : ""));
    }

    private static string Short(string text) => text.Length <= 60 ? text : text[..59] + "…";

    private async Task<IReadOnlyList<ResultRow>> RunStepAsync(Step step, Dictionary<string, string> filters, int max, IProgress<ProgressInfo> progress,
        List<string> warnings, CancellationToken ct)
    {
        switch (step.Kind)
        {
            case StepKind.Single:
                return [new ResultRow(step.Target) { Platform = step.Platform ?? PlatformDetector.Detect(step.Target) ?? "" }];
            case StepKind.Catalog:
                try
                {
                    var items = await catalog.ListAsync(step.Target, Math.Min(max, VideoCatalogService.MaxEntries), ct, HasCatalogFilter);
                    return [.. VideoCatalogService.Filter(items, DateFrom, DateTo, SortBy).Select(e => ResultRow.FromCatalog(e, step.Platform))];
                }
                catch (DownloadException) when (!HasCatalogFilter)
                {
                    // Không liệt kê được: coi như video đơn (đường dự phòng riêng như Bilibili nằm ở bước lấy thông tin/tải).
                    return [new ResultRow(step.Target) { Platform = step.Platform ?? "" }];
                }
            case StepKind.Channel:
            {
                var crawler = crawl.Resolve(step.Target, step.Platform);
                var kind = crawler.Platform is "instagram" or "xiaohongshu" or "weibo" ? CrawlKind.Profile : CrawlKind.Channel;
                if (!crawler.Supports.Contains(kind)) kind = kind == CrawlKind.Profile ? CrawlKind.Channel : CrawlKind.Profile;
                if (!crawler.Supports.Contains(kind)) throw new NotSupportedException($"{NameOf(crawler.Platform)} chưa hỗ trợ quét kênh / hồ sơ.");
                return await CrawlRowsAsync(kind, step.Target, crawler.Platform, "scan_channel", ForPlatform(filters, crawler.Platform), max, progress, warnings, ct);
            }
            case StepKind.Search:
            {
                var platform = step.Platform!;
                if (Supported(platform, CrawlKind.Search))
                    return await CrawlRowsAsync(CrawlKind.Search, step.Target, platform, "search", filters, max, progress, warnings, ct);
                if (!VideoCatalogService.CanSearch(platform)) throw new NotSupportedException($"{NameOf(platform)} chưa hỗ trợ tìm kiếm theo từ khoá.");
                var found = await catalog.SearchAsync(platform, step.Target, Math.Min(max, 50), ct, HasCatalogFilter);
                return [.. VideoCatalogService.Filter(found, DateFrom, DateTo, SortBy).Select(e => ResultRow.FromCatalog(e, platform))];
            }
            case StepKind.Hashtag:
            {
                var platform = step.Platform!;
                if (!Supported(platform, CrawlKind.Hashtag)) throw new NotSupportedException($"{NameOf(platform)} chưa hỗ trợ quét hashtag.");
                return await CrawlRowsAsync(CrawlKind.Hashtag, step.Target, platform, "hashtag", filters, max, progress, warnings, ct);
            }
            default:
            {
                var platform = step.Platform!;
                var category = SelectedCategory ?? PlatformCategories.All.Key;
                var f = ForPlatform(filters, platform);
                f["topic"] = category;
                var result = await discovery.DiscoverAsync(new DiscoveryQuery(platform, "trending", step.Target, category, max, SortBy, f), progress, ct);
                return ToRows(result, warnings);
            }
        }
    }

    private async Task<IReadOnlyList<ResultRow>> CrawlRowsAsync(CrawlKind kind, string target, string platform, string runType, Dictionary<string, string> filters,
        int max, IProgress<ProgressInfo> progress, List<string> warnings, CancellationToken ct)
    {
        var result = await crawl.CrawlAsync(new CrawlRequest(kind, target, max, Filters: filters), new CrawlOptions(platform, runType), progress, ct);
        return ToRows(result, warnings);
    }

    private static IReadOnlyList<ResultRow> ToRows(CrawlResult result, List<string> warnings)
    {
        if (result.Warning is { Length: > 0 } warning) warnings.Add(warning);
        return [.. result.Items.Where(i => !string.IsNullOrWhiteSpace(i.Url)).Select(ResultRow.FromContent)];
    }

    [RelayCommand]
    private Task SavePlexServerAsync() => Guard(async () =>
    {
        var server = PlexSource.ValidateServer(PlexServerUrl);
        await settings.SetAsync("download.plex", new PlexDownloadSettings { ServerUrl = server.AbsoluteUri });
        dialogs.Info("Plex", "Đã lưu địa chỉ server. Nhập token riêng tại Cài đặt → Nền tảng → Plex.");
    });

    [RelayCommand]
    private Task ImportFileAsync() => Guard(async () =>
    {
        var path = dialogs.OpenFile("Nhập danh sách link", ExcelFilter);
        if (path is null) return;
        var imported = await importer.ReadAsync(path);
        UrlsText = string.Join('\n', imported.Urls);
        dialogs.Info("Nhập danh sách", $"Đọc được {imported.Urls.Count} liên kết từ {imported.FileName}. Bấm Lấy danh sách để xem trước.");
    });

    [RelayCommand]
    private Task SaveTemplateAsync() => Guard(async () =>
    {
        var path = dialogs.SaveFile("Lưu Excel mẫu", "Excel (*.xlsx)|*.xlsx", "Link_Download_Template.xlsx");
        if (path is null) return;
        await importer.WriteTemplateAsync(path);
        dialogs.Info("Excel mẫu", "Đã lưu Excel mẫu.");
    });

    [RelayCommand]
    private void Paste()
    {
        try
        {
            if (!System.Windows.Clipboard.ContainsText()) return;
            var text = System.Windows.Clipboard.GetText().Trim();
            if (text.Length > 0) UrlsText = UrlsText.Trim().Length == 0 ? text : UrlsText.TrimEnd() + "\n" + text;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            dialogs.Error("Không đọc được clipboard (đang bị ứng dụng khác giữ); thử lại.");
        }
    }
}
