use crate::{http::request_json, oauth_provider::OAuthProvider, traffic::RequestContext};
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;
use supermooo_core::AppResult;
use supermooo_infrastructure::{cancellation::Cancellation, network::account_route::AccountHttp};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
};

pub(crate) const RESPONSE_LIMIT: usize = 2 * 1024 * 1024;
pub(crate) struct Graph<'a> {
    pub route: &'a AccountHttp,
    pub token: &'a str,
    pub context: &'a RequestContext,
    pub cancel: &'a Cancellation,
}

impl Graph<'_> {
    pub async fn get(&self, url: &str) -> AppResult<Value> {
        request_json(
            self.route
                .client
                .get(graph_url(url)?)
                .bearer_auth(self.token),
            OAuthProvider::Meta,
            RESPONSE_LIMIT,
            self.cancel,
            Some(self.context),
        )
        .await
    }

    pub async fn post(&self, url: &str, form: &[(&str, &str)]) -> AppResult<Value> {
        request_json(
            self.route
                .client
                .post(graph_url(url)?)
                .bearer_auth(self.token)
                .form(form),
            OAuthProvider::Meta,
            RESPONSE_LIMIT,
            self.cancel,
            Some(self.context),
        )
        .await
    }

    pub async fn upload_file(
        &self,
        url: &str,
        field: &str,
        path: &Path,
        source: (File, u64, &str),
        extra: &[(&str, &str)],
    ) -> AppResult<Value> {
        let (file, size, mime) = source;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| "image".into());
        let part = reqwest::multipart::Part::stream_with_length(file, size)
            .file_name(file_name)
            .mime_str(mime)?;
        let mut form = reqwest::multipart::Form::new().part(field.to_owned(), part);
        for (name, value) in extra {
            form = form.text((*name).to_owned(), (*value).to_owned());
        }
        request_json(
            self.route
                .client
                .post(graph_url(url)?)
                .bearer_auth(self.token)
                .timeout(Duration::from_secs(1800))
                .multipart(form),
            OAuthProvider::Meta,
            RESPONSE_LIMIT,
            self.cancel,
            Some(self.context),
        )
        .await
    }
}

fn graph_url(value: &str) -> AppResult<Url> {
    let mut url = Url::parse(value).map_err(|_| "Địa chỉ Meta Graph không hợp lệ.")?;
    if url.scheme() != "https"
        || url.host_str() != Some("graph.facebook.com")
        || url.port_or_known_default() != Some(443)
        || !url.path().starts_with("/v26.0/")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Địa chỉ không thuộc Meta Graph API.".into());
    }
    if url
        .query_pairs()
        .any(|(key, _)| key.eq_ignore_ascii_case("access_token"))
    {
        let pairs = url
            .query_pairs()
            .filter(|(key, _)| !key.eq_ignore_ascii_case("access_token"))
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        url.set_query(None);
        url.query_pairs_mut().extend_pairs(pairs);
    }
    Ok(url)
}

pub(crate) fn id_valid(id: &str) -> bool {
    (5..=25).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}
pub(crate) fn caption(title: &str, description: &str, tags: &str) -> String {
    let tags = serde_json::from_str::<Vec<String>>(tags).unwrap_or_default();
    let tags = tags
        .iter()
        .filter_map(|tag| {
            let tag = tag.trim().trim_start_matches('#');
            (!tag.is_empty()).then(|| format!("#{tag}"))
        })
        .collect::<Vec<_>>()
        .join(" ");
    [title.trim(), description.trim(), &tags]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(crate) async fn verify_source(
    path: &Path,
    size: u64,
    sha256: &str,
    cancel: &Cancellation,
) -> AppResult<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut file = File::from_std(options.open(path)?);
    if file.metadata().await?.len() != size {
        return Err("Dung lượng video đã thay đổi. Tạo bài từ file hiện tại.".into());
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        cancel.check()?;
        let bytes = file.read(&mut buffer).await?;
        if bytes == 0 {
            break;
        }
        hash.update(&buffer[..bytes]);
    }
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha256) {
        return Err("Video khác file đã lưu trong kho. Tạo bài từ file hiện tại.".into());
    }
    file.seek(SeekFrom::Start(0)).await?;
    Ok(file)
}
