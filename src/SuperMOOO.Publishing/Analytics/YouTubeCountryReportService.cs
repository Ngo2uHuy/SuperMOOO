using SuperMOOO.Publishing.Connectors;
using SuperMOOO.Publishing.Connectors.YouTube;
using SuperMOOO.Publishing.Contracts;
using SuperMOOO.Publishing.Http;
using SuperMOOO.Publishing.OAuth;
using SuperMOOO.Publishing.Publications;

namespace SuperMOOO.Publishing.Analytics;

public sealed record CountryReportDto(IReadOnlyList<YouTubeCountryRow> Rows, string? Note);

/// <summary>
/// Báo cáo YouTube theo quốc gia (tab "Hiệu quả"): đọc trực tiếp, không lưu DB. Đi qua cùng tuyến/token của tài khoản như đồng bộ nền
/// và trừ 1 lượt vào ngân sách đọc số liệu YouTube trong ngày.
/// </summary>
[Service]
public sealed class YouTubeCountryReportService(
    IDestinationRepository destinations,
    IConnectionRepository connections,
    ConnectorRegistry registry,
    OAuthTokenService tokens,
    PublishHttpClients http,
    IQuotaLedger ledger,
    IPublishSettingsStore settings,
    IClock clock,
    AnalyticsOptions options)
{
    public async Task<List<SocialDestination>> ListChannelsAsync(CancellationToken ct) =>
        [.. (await destinations.ListAsync(null, false, ct)).Where(d => d.Platform == SocialPlatform.YouTube && d.Enabled)];

    public async Task<CountryReportDto> GetAsync(string destinationId, DateOnly start, DateOnly end, CancellationToken ct)
    {
        if (end < start) throw new PublishingException(PublishingErrors.InvalidRequest, "Khoảng ngày không hợp lệ.");
        var destination = await destinations.GetAsync(destinationId, ct);
        var connection = destination is null ? null : await connections.GetAsync(destination.ConnectionId, ct);
        if (destination is null || connection is null || destination.RemovedUtc is not null)
            throw new PublishingException(PublishingErrors.NotFound, "Không tìm thấy kênh YouTube.");
        if (connection.ApiStatus != ApiStatus.Connected)
            throw new PublishingException(PublishingErrors.InvalidRequest, $"Tài khoản \"{connection.DisplayName}\" cần kết nối lại.");
        if (registry.Find(SocialPlatform.YouTube) is not YouTubeConnector connector)
            throw new PublishingException(PublishingErrors.InvalidRequest, "Chưa có connector YouTube.");

        var now = clock.UtcNow;
        var budget = await AnalyticsSettingsStore.BudgetAsync(settings, options, SocialPlatform.YouTube, ct);
        if (!await ledger.TryConsumeAsync("analytics", AnalyticsSettingsStore.LedgerKey(SocialPlatform.YouTube), "country", 1, budget,
                AnalyticsSettingsStore.DayStart(now), AnalyticsSettingsStore.DayEnd(now), ct))
            throw new PublishingException(PublishingErrors.InvalidRequest, $"Hết ngân sách đọc số liệu YouTube trong ngày ({budget} lượt).");

        try
        {
            using var lease = await http.AcquireAsync(connection.Id, ct);
            var session = new ConnectorSession(connection.Id, lease.Client, tokens.SourceFor(connection, destination));
            var report = await connector.ReadCountryReportAsync(session, connection.Scopes, start, end, ct);
            return new(report.Rows, report.Note);
        }
        catch (ConnectorException e)
        {
            throw new PublishingException(PublishingErrors.InvalidRequest, e.Message);
        }
        catch (NetworkRequestBlockedException b)
        {
            throw new PublishingException(PublishingErrors.InvalidRequest, b.Message);
        }
        catch (AccountRouteUnavailableException r)
        {
            throw new PublishingException(PublishingErrors.VpnDown, r.Message);
        }
    }
}
