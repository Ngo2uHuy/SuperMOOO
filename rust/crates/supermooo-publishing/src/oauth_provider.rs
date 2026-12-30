use crate::{connections::read_publish_settings, oauth::Pkce};
use serde_json::Value;
use supermooo_core::AppResult;
use supermooo_data::{Database, settings::field};

pub const META_API: &str = "https://graph.facebook.com/v26.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthProvider {
    Google,
    Meta,
    TikTok,
}

#[derive(Clone, Default)]
pub struct OAuthOptions {
    pub youtube_analytics: bool,
    pub youtube_force_ssl: bool,
    pub youtube_monetary: bool,
    pub tiktok_publish: bool,
    pub tiktok_audited: bool,
    pub tiktok_stats: bool,
    pub meta_insights: bool,
    pub meta_page_info: bool,
    pub meta_webview: bool,
    pub meta_loopback_ip: bool,
}

impl OAuthOptions {
    pub fn load(database: &Database) -> AppResult<Self> {
        let settings = read_publish_settings(&database.open_read_only()?)?;
        let values = field(&settings, "Values");
        let get = |key: &str| {
            values
                .and_then(|values| values.get(key))
                .and_then(Value::as_str)
        };
        let flag = |key| get(key).is_some_and(|value| value.eq_ignore_ascii_case("true"));
        Ok(Self {
            youtube_analytics: flag("youtube_analytics_enabled"),
            youtube_force_ssl: flag("youtube_force_ssl_enabled"),
            youtube_monetary: flag("youtube_monetary_enabled"),
            tiktok_publish: flag("tiktok_request_publish_scope"),
            tiktok_audited: flag("tiktok_direct_post_audited"),
            tiktok_stats: flag("tiktok_request_stats_scopes"),
            meta_insights: flag("meta_request_insights_scopes"),
            meta_page_info: flag("meta_request_page_info_scope"),
            meta_webview: get("meta_login_flow") == Some("WebView"),
            meta_loopback_ip: get("meta_loopback_host") == Some("127.0.0.1"),
        })
    }
}

impl OAuthProvider {
    pub fn for_platform(platform: &str) -> AppResult<Self> {
        match platform {
            "YouTube" => Ok(Self::Google),
            "Facebook" | "Instagram" => Ok(Self::Meta),
            "TikTok" => Ok(Self::TikTok),
            _ => Err("Nền tảng chưa hỗ trợ kết nối OAuth.".into()),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Meta => "Meta",
            Self::TikTok => "TikTok",
        }
    }

    pub const fn callback_name(self) -> &'static str {
        match self {
            Self::Google => "youtube",
            Self::Meta => "meta",
            Self::TikTok => "tiktok",
        }
    }

    pub fn callback_host(self, options: &OAuthOptions) -> &'static str {
        if self == Self::Meta && !options.meta_loopback_ip {
            "localhost"
        } else {
            "127.0.0.1"
        }
    }

    pub const fn token_endpoint(self) -> &'static str {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token",
            Self::Meta => "https://graph.facebook.com/v26.0/oauth/access_token",
            Self::TikTok => "https://open.tiktokapis.com/v2/oauth/token/",
        }
    }

    pub fn scopes(self, options: &OAuthOptions) -> Vec<&'static str> {
        let mut scopes = match self {
            Self::Google => vec![
                "https://www.googleapis.com/auth/youtube.upload",
                "https://www.googleapis.com/auth/youtube.readonly",
            ],
            Self::Meta => vec![
                "pages_show_list",
                "pages_read_engagement",
                "pages_manage_posts",
                "instagram_basic",
                "instagram_content_publish",
            ],
            Self::TikTok => vec!["user.info.basic", "video.upload"],
        };
        match self {
            Self::Google => {
                if options.youtube_analytics {
                    scopes.push("https://www.googleapis.com/auth/yt-analytics.readonly");
                }
                if options.youtube_force_ssl {
                    scopes.push("https://www.googleapis.com/auth/youtube.force-ssl");
                }
                if options.youtube_monetary {
                    scopes.push("https://www.googleapis.com/auth/yt-analytics-monetary.readonly");
                }
            }
            Self::Meta => {
                if options.meta_insights {
                    scopes.extend(["read_insights", "instagram_manage_insights"]);
                }
                if options.meta_page_info {
                    scopes.push("pages_manage_metadata");
                }
            }
            Self::TikTok => {
                if options.tiktok_publish {
                    scopes.push("video.publish");
                }
                if options.tiktok_stats {
                    scopes.extend(["video.list", "user.info.stats"]);
                }
            }
        }
        scopes
    }

    pub fn authorize_url(
        self,
        client_id: &str,
        redirect_uri: &str,
        state: &str,
        verifier: &str,
        options: &OAuthOptions,
    ) -> AppResult<String> {
        let redirect = reqwest::Url::parse(redirect_uri)?;
        if redirect.scheme() != "http"
            || !matches!(redirect.host_str(), Some("localhost" | "127.0.0.1"))
            || redirect.port() != Some(crate::oauth_callback::DEFAULT_PORT)
            || redirect.path() != format!("/callback/{}", self.callback_name())
            || redirect.query().is_some()
            || redirect.fragment().is_some()
            || !redirect.username().is_empty()
            || redirect.password().is_some()
        {
            return Err("Địa chỉ callback OAuth không hợp lệ.".into());
        }
        if client_id.is_empty() || state.is_empty() || !(43..=128).contains(&verifier.len()) {
            return Err("Thiếu thông tin phiên OAuth.".into());
        }
        let endpoint = match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Meta => "https://www.facebook.com/v26.0/dialog/oauth",
            Self::TikTok => "https://www.tiktok.com/v2/auth/authorize/",
        };
        let mut url = reqwest::Url::parse(endpoint)?;
        let scope = self
            .scopes(options)
            .join(if self == Self::Google { " " } else { "," });
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair(
                    if self == Self::TikTok {
                        "client_key"
                    } else {
                        "client_id"
                    },
                    client_id,
                )
                .append_pair("redirect_uri", redirect.as_str())
                .append_pair("response_type", "code")
                .append_pair("scope", &scope)
                .append_pair("state", state);
            if self == Self::Google {
                query
                    .append_pair("access_type", "offline")
                    .append_pair("prompt", "consent")
                    .append_pair("include_granted_scopes", "true");
            }
            if self != Self::Meta {
                query
                    .append_pair(
                        "code_challenge",
                        &if self == Self::TikTok {
                            Pkce::challenge_hex(verifier)
                        } else {
                            Pkce::challenge_s256(verifier)
                        },
                    )
                    .append_pair("code_challenge_method", "S256");
            }
        }
        Ok(url.into())
    }
}
