namespace SuperMOOO.Core.Publishing;

public static class ConnectionModes
{
    public const string OAuth = "oauth";
    public const string WebSession = "web_session";
    public const string KeyPrefix = "publishing.connection_mode:";
    public const string WebUploadPending = "Phiên web không đăng qua API: bài đến hạn chuyển sang \"Đăng có hỗ trợ\" ở màn Đăng bài (S14), bạn tự bấm đăng trên nền tảng rồi dán link bài.";
    /// <summary>Remote id của đích đại diện tài khoản phiên web (đồng bộ kênh cần API nên không có danh sách kênh thật).</summary>
    public const string WebDestinationRemoteId = "web-session";

    /// <summary>Tên đích phiên web: ghi rõ cần đăng tay để S14/S22 nhìn là biết.</summary>
    public static string WebDestinationTitle(SocialConnection connection) => $"{connection.DisplayName} · phiên web (đăng tay)";

    public static bool SupportsWebSession(SocialPlatform platform) =>
        platform is SocialPlatform.YouTube or SocialPlatform.Facebook or SocialPlatform.TikTok;

    /// <summary>Trang tải lên của nền tảng cho "Đăng có hỗ trợ": người dùng tự chọn file và bấm đăng.</summary>
    public static string ManualUploadUrl(SocialPlatform platform) => platform switch
    {
        SocialPlatform.YouTube => "https://www.youtube.com/upload",
        SocialPlatform.Facebook => "https://business.facebook.com/latest/composer",
        SocialPlatform.Instagram => "https://www.instagram.com/",
        SocialPlatform.TikTok => "https://www.tiktok.com/tiktokstudio/upload",
        _ => "https://www.google.com"
    };

    public static async Task<string> GetAsync(IPublishSettingsStore settings, string connectionId, CancellationToken ct) =>
        (await settings.GetAsync(KeyPrefix + connectionId, ct)) switch
        {
            null or "" or OAuth => OAuth,
            WebSession => WebSession,
            _ => throw new InvalidOperationException("Phương án kết nối đã lưu không hợp lệ. Chọn lại phương án trong S23.")
        };
}
