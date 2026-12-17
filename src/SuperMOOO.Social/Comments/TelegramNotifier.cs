using SuperMOOO.Social.Crawlers;

namespace SuperMOOO.Social.Comments;

// Section "notify.telegram": chat id (bot token nằm ở secret notify:telegram/bot_token).
public sealed class TelegramSettings
{
    public string? ChatId { get; set; }
}

/// <summary>Gửi thông báo Telegram; chưa cấu hình token/chat id thì bỏ qua êm (không phải lỗi).</summary>
[Service(As = [typeof(INotifier)])]
public sealed class TelegramNotifier(CrawlHttp http, ISecretStore secrets, ISettingsStore settings) : INotifier
{
    public static readonly SecretKey TokenKey = new("notify:telegram", "bot_token");

    public async Task SendAsync(string message, CancellationToken ct)
    {
        var token = await secrets.GetAsync(TokenKey, ct);
        var chat = settings.Get<TelegramSettings>("notify.telegram").ChatId;
        if (string.IsNullOrWhiteSpace(token) || string.IsNullOrWhiteSpace(chat)) return;

        using var form = new FormUrlEncodedContent(new Dictionary<string, string> { ["chat_id"] = chat, ["text"] = message, ["parse_mode"] = "Markdown" });
        await http.SendAsync("telegram", HttpMethod.Post, $"https://api.telegram.org/bot{token}/sendMessage", content: form, timeout: TimeSpan.FromSeconds(10), ct: ct);
    }

    // Giới hạn sendMessage là 4096 ký tự; chừa chỗ cho thẻ HTML.
    private const int MaxMessage = 4000;

    public async Task<bool> IsConfiguredAsync(CancellationToken ct = default) =>
        !string.IsNullOrWhiteSpace(settings.Get<TelegramSettings>("notify.telegram").ChatId) && !string.IsNullOrWhiteSpace(await secrets.GetAsync(TokenKey, ct));

    /// <summary>Gửi tin HTML (parse_mode HTML), tự tách theo dòng nếu dài quá giới hạn; mỗi dòng phải tự đóng thẻ. Trả false khi chưa cấu hình token/chat id.</summary>
    public async Task<bool> SendHtmlAsync(string html, CancellationToken ct = default)
    {
        var token = await secrets.GetAsync(TokenKey, ct);
        var chat = settings.Get<TelegramSettings>("notify.telegram").ChatId;
        if (string.IsNullOrWhiteSpace(token) || string.IsNullOrWhiteSpace(chat)) return false;

        foreach (var part in Split(html))
        {
            using var form = new FormUrlEncodedContent(new Dictionary<string, string>
            {
                ["chat_id"] = chat, ["text"] = part, ["parse_mode"] = "HTML", ["disable_web_page_preview"] = "true"
            });
            await http.SendAsync("telegram", HttpMethod.Post, $"https://api.telegram.org/bot{token}/sendMessage", content: form, timeout: TimeSpan.FromSeconds(15), ct: ct);
        }

        return true;
    }

    private static IEnumerable<string> Split(string text)
    {
        var current = new System.Text.StringBuilder();
        foreach (var line in text.Split('\n'))
        {
            var piece = line.Length > MaxMessage ? line[..MaxMessage] : line;
            if (current.Length > 0 && current.Length + piece.Length + 1 > MaxMessage)
            {
                yield return current.ToString();
                current.Clear();
            }

            if (current.Length > 0) current.Append('\n');
            current.Append(piece);
        }

        if (current.Length > 0) yield return current.ToString();
    }

    public async Task SendMediaAsync(string message, string mediaPath, CancellationToken ct = default)
    {
        var token = await secrets.GetAsync(TokenKey, ct);
        var chat = settings.Get<TelegramSettings>("notify.telegram").ChatId;
        if (string.IsNullOrWhiteSpace(token) || string.IsNullOrWhiteSpace(chat)) return;

        // Nếu là URL web (ví dụ ảnh thumbnail): gửi sendPhoto với URL
        if (Uri.TryCreate(mediaPath, UriKind.Absolute, out var uri) && (uri.Scheme == "http" || uri.Scheme == "https"))
        {
            try
            {
                using var form = new FormUrlEncodedContent(new Dictionary<string, string>
                {
                    ["chat_id"] = chat, ["photo"] = mediaPath, ["caption"] = message, ["parse_mode"] = "Markdown"
                });
                await http.SendAsync("telegram", HttpMethod.Post, $"https://api.telegram.org/bot{token}/sendPhoto", content: form, timeout: TimeSpan.FromSeconds(15), ct: ct);
                return;
            }
            catch
            {
                // Fallback nếu gửi link ảnh lỗi
            }
        }
        else if (File.Exists(mediaPath))
        {
            var ext = Path.GetExtension(mediaPath).ToLowerInvariant();
            var info = new FileInfo(mediaPath);

            // Ảnh local: gửi sendPhoto qua multipart
            if (ext is ".jpg" or ".jpeg" or ".png" or ".webp")
            {
                try
                {
                    using var form = new MultipartFormDataContent();
                    form.Add(new StringContent(chat), "chat_id");
                    form.Add(new StringContent(message), "caption");
                    form.Add(new StringContent("Markdown"), "parse_mode");
                    await using var file = File.OpenRead(mediaPath);
                    form.Add(new StreamContent(file), "photo", Path.GetFileName(mediaPath));
                    await http.SendAsync("telegram", HttpMethod.Post, $"https://api.telegram.org/bot{token}/sendPhoto", content: form, timeout: TimeSpan.FromSeconds(30), ct: ct);
                    return;
                }
                catch
                {
                    // Fallback
                }
            }
            // Video local < 48MB: gửi sendVideo qua multipart
            else if (ext is ".mp4" or ".mov" or ".mkv" && info.Length < 48L * 1024 * 1024)
            {
                try
                {
                    using var form = new MultipartFormDataContent();
                    form.Add(new StringContent(chat), "chat_id");
                    form.Add(new StringContent(message), "caption");
                    form.Add(new StringContent("Markdown"), "parse_mode");
                    form.Add(new StringContent("true"), "supports_streaming");
                    await using var file = File.OpenRead(mediaPath);
                    form.Add(new StreamContent(file), "video", Path.GetFileName(mediaPath));
                    await http.SendAsync("telegram", HttpMethod.Post, $"https://api.telegram.org/bot{token}/sendVideo", content: form, timeout: TimeSpan.FromMinutes(2), ct: ct);
                    return;
                }
                catch
                {
                    // Fallback
                }
            }
        }

        // Mặc định hoặc khi gửi file lỗi / file quá lớn: gửi tin nhắn text
        await SendAsync(message, ct);
    }
}
