using System.Globalization;
using System.Net;
using System.Text;
using Microsoft.Extensions.Logging;
using Quartz;
using SuperMOOO.Social.Comments;

namespace SuperMOOO.Social.Listening;

// Section "viral.telegram": cấu hình báo cáo viral định kỳ gửi Telegram (token/chat id dùng chung "notify.telegram" với S08).
public sealed class ViralTelegramSettings
{
    public bool Daily { get; set; }
    public bool Weekly { get; set; }
    public bool Monthly { get; set; }
    public string Time { get; set; } = "08:00";
    public List<string> Platforms { get; set; } = ["youtube", "tiktok"];
    public string Region { get; set; } = "VN";
    public int Top { get; set; } = 10;
    public bool IncludeMusic { get; set; } = true;
    public bool IncludeSearches { get; set; } = true;
}

// Section "viral.telegram.sent": ngày bắt đầu kỳ đã gửi (giờ máy); tách riêng để lưu cấu hình từ màn hình không ghi đè mốc của lịch nền.
public sealed class ViralTelegramSent
{
    public DateTime? Daily { get; set; }
    public DateTime? Weekly { get; set; }
    public DateTime? Monthly { get; set; }
}

/// <summary>
/// Báo cáo viral định kỳ qua Telegram: hằng ngày (top hôm nay), thứ Hai (top tuần), ngày 1 (top tháng) vào giờ hẹn (giờ máy).
/// Mỗi kỳ gửi một lần; mở app sau giờ hẹn mà kỳ chưa gửi thì gửi bù một lần. Lỗi chỉ ghi log, lượt sau (≥ 30 phút) thử lại.
/// </summary>
[Service]
public sealed class ViralTelegramService(ViralReportService reports, TelegramNotifier telegram, ISettingsStore settings, ILogger<ViralTelegramService> log)
{
    public const string Section = "viral.telegram";
    private const string SentSection = "viral.telegram.sent";
    private static readonly TimeSpan RetryAfter = TimeSpan.FromMinutes(30);

    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly Dictionary<ViralPeriod, DateTime> _lastAttempt = [];

    public static TimeSpan ParseTime(string? text) =>
        TimeSpan.TryParseExact(text?.Trim(), [@"h\:mm", @"hh\:mm"], CultureInfo.InvariantCulture, out var t) && t < TimeSpan.FromDays(1) ? t : new TimeSpan(8, 0, 0);

    /// <summary>Ngày bắt đầu kỳ chứa now: hôm nay, thứ Hai đầu tuần, ngày 1 đầu tháng.</summary>
    public static DateTime PeriodStart(ViralPeriod period, DateTime now) => period switch
    {
        ViralPeriod.Today => now.Date,
        ViralPeriod.Week => now.Date.AddDays(-(((int)now.DayOfWeek + 6) % 7)),
        _ => new DateTime(now.Year, now.Month, 1)
    };

    public async Task RunDueAsync(CancellationToken ct)
    {
        var cfg = settings.Get<ViralTelegramSettings>(Section);
        if (!cfg.Daily && !cfg.Weekly && !cfg.Monthly) return;
        if (!await telegram.IsConfiguredAsync(ct)) return;

        await _gate.WaitAsync(ct);
        try
        {
            var now = DateTime.Now;
            var at = ParseTime(cfg.Time);
            foreach (var (period, enabled) in new[] { (ViralPeriod.Today, cfg.Daily), (ViralPeriod.Week, cfg.Weekly), (ViralPeriod.Month, cfg.Monthly) })
            {
                if (!enabled) continue;
                var start = PeriodStart(period, now);
                if (now < start + at || Sent(period) == start) continue;
                if (_lastAttempt.TryGetValue(period, out var last) && now - last < RetryAfter) continue;

                _lastAttempt[period] = now;
                try
                {
                    var report = await reports.BuildAsync(Query(cfg, period), ct: ct);
                    // Mọi nguồn đều lỗi (mất mạng, hết hạn mức…) thì không đánh dấu đã gửi để lượt sau thử lại.
                    if (report.IsEmpty && report.Notes.Any(n => n.IsError))
                    {
                        log.LogWarning("Báo cáo viral {Period} chưa gửi: không nguồn nào trả dữ liệu ({Errors})", period,
                            string.Join("; ", report.Notes.Where(n => n.IsError).Select(n => $"{n.Platform}: {n.Message}")));
                        continue;
                    }

                    if (!await telegram.SendHtmlAsync(Format(report), ct)) return;
                    await MarkSentAsync(period, start, ct);
                    log.LogInformation("Đã gửi báo cáo viral {Period} qua Telegram", period);
                }
                catch (Exception ex) when (ex is not OperationCanceledException)
                {
                    log.LogWarning("Gửi báo cáo viral {Period} qua Telegram lỗi: {Error}", period, ex.Message);
                }
            }
        }
        finally { _gate.Release(); }
    }

    /// <summary>Gửi ngay một báo cáo theo kỳ đang chọn (nút "Gửi thử"), không ghi mốc đã gửi. Trả false khi chưa cấu hình Telegram.</summary>
    public async Task<bool> SendNowAsync(ViralTelegramSettings cfg, ViralPeriod period, CancellationToken ct)
    {
        if (!await telegram.IsConfiguredAsync(ct)) return false;
        var report = await reports.BuildAsync(Query(cfg, period), ct: ct);
        return await telegram.SendHtmlAsync(Format(report), ct);
    }

    private static ViralQuery Query(ViralTelegramSettings cfg, ViralPeriod period) =>
        new(period, cfg.Region, cfg.Platforms, Math.Clamp(cfg.Top, 1, 30), cfg.IncludeMusic, cfg.IncludeSearches);

    private DateTime? Sent(ViralPeriod period)
    {
        var sent = settings.Get<ViralTelegramSent>(SentSection);
        return period switch { ViralPeriod.Today => sent.Daily, ViralPeriod.Week => sent.Weekly, _ => sent.Monthly };
    }

    private async Task MarkSentAsync(ViralPeriod period, DateTime start, CancellationToken ct)
    {
        var sent = settings.Get<ViralTelegramSent>(SentSection);
        switch (period)
        {
            case ViralPeriod.Today: sent.Daily = start; break;
            case ViralPeriod.Week: sent.Weekly = start; break;
            default: sent.Monthly = start; break;
        }

        await settings.SetAsync(SentSection, sent, ct);
    }

    private static string E(string? text) => WebUtility.HtmlEncode(text ?? "");

    private static string N(long? value) => value switch
    {
        null => "—",
        >= 1_000_000_000 => (value.Value / 1e9).ToString("0.#", CultureInfo.InvariantCulture) + "B",
        >= 1_000_000 => (value.Value / 1e6).ToString("0.#", CultureInfo.InvariantCulture) + "M",
        >= 1_000 => (value.Value / 1e3).ToString("0.#", CultureInfo.InvariantCulture) + "K",
        _ => value.Value.ToString(CultureInfo.InvariantCulture)
    };

    private static string Link(string? url, string text) =>
        url is { Length: > 0 } && Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https"
            ? $"<a href=\"{E(url)}\">{E(text)}</a>"
            : E(text);

    /// <summary>Tin HTML gọn; mỗi dòng tự đóng thẻ để TelegramNotifier tách theo dòng khi quá 4096 ký tự.</summary>
    public static string Format(ViralReport report)
    {
        var q = report.Query;
        var region = TrendCatalog.RegionNames.TryGetValue(q.Region, out var name) ? name : q.Region;
        var sb = new StringBuilder();
        sb.Append("<b>Viral ").Append(E(ViralCatalog.Label(q).ToLowerInvariant())).Append(" · ").Append(E(region)).Append("</b>\n");
        sb.Append("<i>").Append(E(DateTime.Now.ToString("dd/MM/yyyy HH:mm", CultureInfo.InvariantCulture))).Append(" · ")
            .Append(E(string.Join(", ", q.Platforms))).Append("</i>\n");

        if (report.Videos.Count > 0)
        {
            sb.Append("\n<b>Top video</b>\n");
            foreach (var (v, i) in report.Videos.Take(q.Limit).Select((v, i) => (v, i)))
                sb.Append(i + 1).Append(". [").Append(E(v.Platform)).Append("] ").Append(Link(v.Item.Url, Trim(v.Item.Title ?? v.Item.ExternalId, 90)))
                    .Append(" · ").Append(N(v.Item.ViewCount)).Append(" view").Append(v.Item.AuthorName is { Length: > 0 } a ? $" · {E(a)}" : "").Append('\n');
        }

        if (report.Hashtags.Count > 0)
        {
            sb.Append("\n<b>Top hashtag</b>\n");
            foreach (var group in report.Hashtags.GroupBy(h => h.Platform))
                sb.Append('[').Append(E(group.Key)).Append("] ")
                    .Append(string.Join(", ", group.Take(q.Limit).Select(h => Link(h.Url, (group.Key is "tiktok" or "youtube" ? "#" : "") + h.Name)
                                                                                + (h.Views is { } views ? $" ({N(views)})" : ""))))
                    .Append('\n');
        }

        if (report.Topics.Count > 0)
        {
            sb.Append("\n<b>Chủ đề viral</b> <i>(đếm từ tiêu đề/hashtag video viral)</i>\n");
            sb.Append(string.Join(", ", report.Topics.Take(q.Limit).Select(t => $"{E((t.IsHashtag ? "#" : "") + t.Keyword)} ({t.Videos} video, {N(t.Views)})"))).Append('\n');
        }

        if (report.Searches.Count > 0)
        {
            sb.Append("\n<b>Top tìm kiếm</b> <i>(Google Trends, 24 giờ qua, lượng tìm kiếm ước lượng của nguồn)</i>\n");
            foreach (var (s, i) in report.Searches.Take(q.Limit).Select((s, i) => (s, i)))
                sb.Append(i + 1).Append(". ").Append(Link(s.Url, s.Query)).Append(s.Traffic is { Length: > 0 } t ? $" · {E(t)}" : "").Append('\n');
        }

        if (report.Music.Count > 0)
        {
            sb.Append("\n<b>Top nhạc</b> <i>(").Append(E(report.MusicSource)).Append(", bảng hiện tại)</i>\n");
            foreach (var song in report.Music.Take(q.Limit))
                sb.Append(song.Rank).Append(". ").Append(Link(song.Url, $"{song.Title} – {song.Artist}")).Append('\n');
        }

        if (report.IsEmpty) sb.Append("\nKhông nguồn nào trả dữ liệu cho kỳ này.\n");
        foreach (var note in report.Notes.Where(n => n.IsError))
            sb.Append("Lỗi ").Append(E(note.Platform)).Append(": ").Append(E(Trim(note.Message, 200))).Append('\n');
        return sb.ToString().TrimEnd();
    }

    private static string Trim(string text, int max)
    {
        var flat = text.ReplaceLineEndings(" ").Trim();
        return flat.Length <= max ? flat : flat[..(max - 1)] + "…";
    }
}

/// <summary>Mỗi 5 phút kiểm tra báo cáo viral đến hạn (cũng là lượt gửi bù sau khi mở app).</summary>
[ScheduledJob("0 0/5 * * * ?")]
[DisallowConcurrentExecution]
public sealed class ViralTelegramJob(ViralTelegramService service) : IJob
{
    public ValueTask Execute(IJobExecutionContext context, CancellationToken cancellationToken) => new(service.RunDueAsync(cancellationToken));
}
