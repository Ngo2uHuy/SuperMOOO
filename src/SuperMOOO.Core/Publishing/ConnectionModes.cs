namespace SuperMOOO.Core.Publishing;

public static class ConnectionModes
{
    public const string OAuth = "oauth";
    public const string WebSession = "web_session";
    public const string KeyPrefix = "publishing.connection_mode:";
    public const string WebUploadPending = "Phiên web chưa có adapter upload HTTP đã xác minh. Dùng phương án 1 để đăng, hoặc ghi nhận luồng bản nháp để hoàn thiện phương án 2.";

    public static bool SupportsWebSession(SocialPlatform platform) =>
        platform is SocialPlatform.YouTube or SocialPlatform.Facebook or SocialPlatform.TikTok;

    public static async Task<string> GetAsync(IPublishSettingsStore settings, string connectionId, CancellationToken ct) =>
        (await settings.GetAsync(KeyPrefix + connectionId, ct)) switch
        {
            null or "" or OAuth => OAuth,
            WebSession => WebSession,
            _ => throw new InvalidOperationException("Phương án kết nối đã lưu không hợp lệ. Chọn lại phương án trong S23.")
        };
}
