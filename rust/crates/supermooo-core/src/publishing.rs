use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SocialPlatform {
    YouTube,
    Facebook,
    Instagram,
    TikTok,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublicationStatus {
    Draft,
    Validating,
    AwaitingApproval,
    Scheduled,
    Uploading,
    Processing,
    Published,
    RetryScheduled,
    NeedsAction,
    Unknown,
    Failed,
    Cancelled,
    AwaitingUser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionMode {
    OAuth,
    WebSession,
}

pub const CONNECTION_MODE_KEY_PREFIX: &str = "publishing.connection_mode:";
pub const WEB_DESTINATION_REMOTE_ID: &str = "web-session";
pub const WEB_UPLOAD_PENDING: &str = "Phiên web không đăng qua API: bài đến hạn chuyển sang \"Đăng có hỗ trợ\" ở màn Đăng bài (S14), bạn tự bấm đăng trên nền tảng rồi dán link bài.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidConnectionMode;

impl fmt::Display for InvalidConnectionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Phương án kết nối đã lưu không hợp lệ. Chọn lại phương án trong S23.")
    }
}

impl std::error::Error for InvalidConnectionMode {}

impl ConnectionMode {
    pub fn from_setting(value: Option<&str>) -> Result<Self, InvalidConnectionMode> {
        match value {
            None | Some("" | "oauth") => Ok(Self::OAuth),
            Some("web_session") => Ok(Self::WebSession),
            Some(_) => Err(InvalidConnectionMode),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::WebSession => "web_session",
        }
    }
}

impl SocialPlatform {
    pub const fn supports_web_session(self) -> bool {
        matches!(self, Self::YouTube | Self::Facebook | Self::TikTok)
    }

    pub const fn manual_upload_url(self) -> &'static str {
        match self {
            Self::YouTube => "https://www.youtube.com/upload",
            Self::Facebook => "https://business.facebook.com/latest/composer",
            Self::Instagram => "https://www.instagram.com/",
            Self::TikTok => "https://www.tiktok.com/tiktokstudio/upload",
            Self::Other => "https://www.google.com",
        }
    }
}

pub fn web_destination_title(display_name: &str) -> String {
    format!("{display_name} · phiên web (đăng tay)")
}
