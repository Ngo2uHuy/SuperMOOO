use std::time::Duration;
use supermooo_core::publishing::SocialPlatform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformLimit {
    pub max_posts_per_day: i32,
    pub min_gap: Duration,
}

// Giữ bảng cấu hình của bản C#; đây không phải giới hạn do nền tảng công bố.
pub const fn defaults(platform: SocialPlatform) -> PlatformLimit {
    let (max_posts_per_day, gap_minutes) = match platform {
        SocialPlatform::YouTube => (6, 60),
        SocialPlatform::Facebook => (25, 15),
        SocialPlatform::Instagram => (25, 30),
        SocialPlatform::TikTok => (15, 30),
        SocialPlatform::Other => (10, 30),
    };
    PlatformLimit {
        max_posts_per_day,
        min_gap: Duration::from_secs(gap_minutes * 60),
    }
}
