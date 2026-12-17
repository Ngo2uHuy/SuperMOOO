namespace SuperMOOO.Publishing.Connectors;

public enum Capability
{
    UploadVideo,
    ResumableUpload,
    ReadPublishStatus,
    ScheduleNative,
    UpdateChannelInfo,
    CreateChannel,
    ReadAnalytics,
    ReconcilePost,
    UploadImages
}

public enum CapabilityStatus { Supported, MissingPermission, RequiresManualStep, NotSupported }

public sealed record CapabilityInfo(Capability Capability, CapabilityStatus Status, string? Note = null);

/// <summary>
/// Việc làm thêm sau khi video đã lên (thumbnail, phụ đề, bình luận đầu). Video đã đăng nên lỗi từng việc chỉ thành ghi chú,
/// không ném ra ngoài (trừ huỷ) và không đổi trạng thái bài.
/// </summary>
public interface IPostPublishConnector
{
    /// <param name="consumeQuota">Trừ quota trước mỗi lệnh gọi (ném khi hết quota).</param>
    /// <returns>Ghi chú cho người dùng (cảnh báo, việc cần làm tay); rỗng = mọi việc xong.</returns>
    Task<IReadOnlyList<string>> AfterPublishAsync(ConnectorSession session, string remoteId, PostPublishExtras extras, string? grantedScopes,
        Func<int, CancellationToken, Task> consumeQuota, CancellationToken ct);
}

/// <param name="Keywords">Từ khoá kênh; null = nền tảng không có trường này (Facebook Page).</param>
public sealed record ChannelInfo(string Description, IReadOnlyList<string>? Keywords);

/// <summary>Đọc/sửa thông tin kênh qua API chính thức (<see cref="Capability.UpdateChannelInfo"/>). Lỗi nền tảng ném <see cref="ConnectorException"/>.</summary>
public interface IChannelInfoConnector
{
    /// <summary>null = hợp lệ.</summary>
    string? ValidateChannelInfo(ChannelInfo info);

    /// <param name="consumeQuota">Trừ quota trước mỗi lệnh gọi (ném khi hết quota).</param>
    Task<ChannelInfo> GetChannelInfoAsync(ConnectorSession session, string remoteId, Func<int, CancellationToken, Task> consumeQuota, CancellationToken ct);

    Task UpdateChannelInfoAsync(ConnectorSession session, string remoteId, ChannelInfo info, Func<int, CancellationToken, Task> consumeQuota,
        CancellationToken ct);
}

/// <summary>
/// Connector nền tảng: chỉ nói chuyện HTTP với nền tảng qua <see cref="ConnectorSession"/>; không biết DB/job.
/// Trạng thái bền (session upload, byte đã xác nhận) đi qua <see cref="IUploadCheckpoint"/> do tầng ứng dụng cung cấp.
/// Lỗi nền tảng ném <see cref="ConnectorException"/>; ngoại lệ chặn của pipeline mạng (rate limit/breaker) đi xuyên qua nguyên vẹn.
/// </summary>
public interface ISocialConnector
{
    string Platform { get; }

    /// <param name="grantedScopes">Scope đã cấp (null = chưa kết nối API).</param>
    IReadOnlyList<CapabilityInfo> GetCapabilities(string? grantedScopes);

    Task<IReadOnlyList<CapabilityInfo>> GetCapabilitiesAsync(string connectionId, CancellationToken ct) =>
        Task.FromResult(GetCapabilities(null));

    /// <summary>Kiểm tra trước upload (định dạng, kích thước, giới hạn metadata). Rỗng = hợp lệ.</summary>
    IReadOnlyList<ValidationIssue> Validate(PublishVariant variant, MediaFile media, DestinationInfo? destination);

    Task<IReadOnlyList<DestinationInfo>> ListDestinationsAsync(ConnectorSession session, CancellationToken ct);

    Task<UploadOutcome> UploadAsync(ConnectorSession session, PublishVariant variant, MediaFile media, UploadState state,
        IUploadCheckpoint checkpoint, CancellationToken ct);

    Task<RemoteStatus> GetStatusAsync(ConnectorSession session, string remoteId, CancellationToken ct);

    /// <param name="uploadCompletedUtc">Lúc upload xong (tầng ứng dụng lưu): nền tảng có hạn hoàn tất (TikTok inbox 24h) tính từ đây.</param>
    Task<RemoteStatus> GetStatusAsync(ConnectorSession session, string remoteId, DateTimeOffset? uploadCompletedUtc, CancellationToken ct) =>
        GetStatusAsync(session, remoteId, ct);

    /// <summary>Tìm video vừa upload khi mất kết quả (timeout/crash sau byte cuối). Không chắc chắn thì không đoán.</summary>
    Task<ReconcileResult> ReconcileAsync(ConnectorSession session, DestinationInfo destination, ReconcileQuery query, CancellationToken ct);

    /// <summary>Trích remote id từ URL người dùng dán (vd "Đã đăng (nhập URL)"); null nếu không hợp lệ.</summary>
    string? ParseRemoteId(string url);

    string RemoteUrl(string remoteId);
}
