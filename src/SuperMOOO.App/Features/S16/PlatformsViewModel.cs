using System.Collections.ObjectModel;
using SuperMOOO.App.Controls;
using SuperMOOO.Social.Platforms;
using SuperMOOO.Core.Publishing;
using SuperMOOO.Infrastructure.Network;

namespace SuperMOOO.App.Features.S16;

public sealed record PlatformRowView(PlatformStatus Status)
{
    public string Id => Status.Platform.Id;
    public string Name => Status.Platform.Name;
    public string State => Status.Status == "configured" ? "Đã cấu hình" : "Chưa cấu hình";
    public string AuthType => Status.AuthType;
    public string Message => Status.Message ?? "";
}

[Service(ServiceLifetime.Transient)]
public sealed partial class PlatformsViewModel(PlatformSessionService sessions, IDialogService dialogs,
    IConnectionRepository connections, WebAccountSessions webSessions) : ObservableObject
{
    [ObservableProperty] public partial string LoginUsername { get; set; } = "";
    [ObservableProperty] public partial bool IsCollectingLogin { get; set; }

    [RelayCommand(IncludeCancelCommand = true)]
    private async Task CollectLoginAsync(string password, CancellationToken ct)
    {
        if (IsCollectingLogin) return;
        IsCollectingLogin = true;
        try
        {
            var selected = Selected ?? throw new InvalidOperationException("Chọn nền tảng trước.");
            var platform = selected.Id switch
            {
                "youtube" => SocialPlatform.YouTube,
                "facebook" => SocialPlatform.Facebook,
                "tiktok" => SocialPlatform.TikTok,
                _ => throw new InvalidOperationException("Tự lấy phiên hiện hỗ trợ YouTube, Facebook và TikTok. Nền tảng này vẫn nhập thông tin thủ công.")
            };
            var username = LoginUsername.Trim();
            if (username.Length == 0 || string.IsNullOrEmpty(password))
                throw new InvalidOperationException("Nhập tài khoản và mật khẩu.");
            var id = "platform-login-" + selected.Id;
            if (await connections.GetAsync(id, ct) is null)
                await connections.UpsertAsync(new SocialConnection
                {
                    Id = id, Platform = platform, DisplayName = "Cài đặt nền tảng — " + selected.Name,
                    CreatedUtc = DateTimeOffset.UtcNow, UpdatedUtc = DateTimeOffset.UtcNow
                }, ct);
            using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(ct);
            lifetime.CancelAfter(TimeSpan.FromMinutes(10));
            Status = "Đang đăng nhập trong Edge; hoàn tất CAPTCHA/2FA nếu được yêu cầu…";
            var result = await webSessions.LoginAsync(id, false,
                message => dialogs.ConfirmAsync("Phiên web", message, "Đã đăng nhập", "Huỷ"), lifetime.Token, username, password);
            var session = await webSessions.LoadAsync(id, ct);
            var host = selected.Id == "youtube" ? "https://www.youtube.com/" : selected.Id == "facebook" ? "https://www.facebook.com/" : "https://www.tiktok.com/";
            var cookies = new System.Net.CookieContainer();
            foreach (var cookie in session.Cookies)
                cookies.Add(new System.Net.Cookie(cookie.Name, cookie.Value, cookie.Path, cookie.Domain) { Secure = cookie.Secure });
            await sessions.SaveAsync(selected.Id, cookies.GetCookieHeader(new Uri(host)), PlatformSecrets.Cookie, ct);
            Status = selected.Name + ": " + result;
            await LoadAsync();
            dialogs.Info("Lấy thông tin", Status);
        }
        catch (OperationCanceledException) { Status = "Đã dừng hoặc hết thời gian lấy thông tin."; }
        catch (Exception ex) { Status = "Lấy thông tin chưa hoàn tất."; dialogs.Error(ex.Message); }
        finally { IsCollectingLogin = false; }
    }

    public ObservableCollection<PlatformRowView> Rows { get; } = [];
    public ObservableCollection<string> SecretNames { get; } = [];

    [ObservableProperty]
    public partial PlatformRowView? Selected { get; set; }

    [ObservableProperty]
    public partial string? SelectedSecretName { get; set; }

    [ObservableProperty]
    public partial string Value { get; set; } = "";

    [ObservableProperty]
    public partial string? Status { get; set; }

    partial void OnSelectedChanged(PlatformRowView? value)
    {
        SecretNames.Clear();
        foreach (var name in value?.Status.Platform.SecretNames ?? []) SecretNames.Add(name);
        SelectedSecretName = SecretNames.FirstOrDefault();
    }

    public async Task LoadAsync()
    {
        var selectedId = Selected?.Id;
        var list = await sessions.ListAsync();
        Rows.Clear();
        foreach (var s in list) Rows.Add(new PlatformRowView(s));
        Selected = Rows.FirstOrDefault(r => r.Id == selectedId) ?? Rows.FirstOrDefault();
    }

    [RelayCommand]
    private Task SaveAsync() => Guard(async () =>
    {
        if (Selected is null || SelectedSecretName is null) return;
        await sessions.SaveAsync(Selected.Id, Value, SelectedSecretName);
        Value = "";
        Status = "Đã lưu (mã hoá DPAPI).";
        await LoadAsync();
    });

    [RelayCommand]
    private Task CheckAsync() => Guard(async () =>
    {
        if (Selected is null) return;
        var result = await sessions.CheckAsync(Selected.Id);
        Status = result.Message;
        await LoadAsync();
    });

    [RelayCommand]
    private Task ClearAsync() => Guard(async () =>
    {
        if (Selected is null || !await dialogs.ConfirmAsync("Xoá thông tin đăng nhập", $"Xoá toàn bộ cookie/token đã lưu của {Selected.Name}?")) return;
        await sessions.ClearAsync(Selected.Id);
        Status = "Đã xoá.";
        await LoadAsync();
    });

    private async Task Guard(Func<Task> action)
    {
        try
        {
            await action();
        }
        catch (ArgumentException ex)
        {
            dialogs.Error(ex.Message);
        }
    }
}
