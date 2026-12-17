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
    public string Expires => Status.ExpiresAt?.LocalDateTime.ToString("dd/MM/yyyy") ?? "";
    public string Updated => Status.Status == "configured" ? Status.CheckedAt?.LocalDateTime.ToString("HH:mm dd/MM/yyyy") ?? "" : "";
}

[Service(ServiceLifetime.Transient)]
public sealed partial class PlatformsViewModel(PlatformSessionService sessions, IDialogService dialogs,
    WebAccountSessions webSessions) : ObservableObject
{
    [ObservableProperty] public partial bool IsCollectingLogin { get; set; }
    [ObservableProperty] public partial string LoginProfile { get; set; } = WebAccountSessions.DefaultLoginProfile;
    public ObservableCollection<string> LoginProfileList { get; } = [];
    [ObservableProperty] public partial KeyValuePair<string, string> LoginBrowser { get; set; }
    public ObservableCollection<KeyValuePair<string, string>> LoginBrowserList { get; } = [];
    public bool IsAppBrowser => LoginBrowser.Key is null or WebAccountSessions.AppBrowser;
    // Nhãn hiển thị → thư mục hồ sơ Chrome/Edge.
    private Dictionary<string, string> _systemProfiles = [];

    partial void OnLoginBrowserChanged(KeyValuePair<string, string> value)
    {
        OnPropertyChanged(nameof(IsAppBrowser));
        RefreshLoginProfiles(null);
    }

    private void RefreshLoginProfiles(string? keep)
    {
        LoginProfileList.Clear();
        if (IsAppBrowser)
        {
            _systemProfiles = [];
            foreach (var p in webSessions.LoginProfiles()) LoginProfileList.Add(p);
            LoginProfile = keep ?? WebAccountSessions.DefaultLoginProfile;
            return;
        }
        var list = WebAccountSessions.SystemProfiles(LoginBrowser.Key);
        _systemProfiles = list.ToDictionary(p => p.Label, p => p.Dir);
        foreach (var p in list) LoginProfileList.Add(p.Label);
        LoginProfile = keep is not null && _systemProfiles.ContainsKey(keep) ? keep : LoginProfileList.FirstOrDefault() ?? "";
    }

    // Trang đăng nhập riêng của từng nền tảng; nền khác mở trang chủ theo tên miền đầu tiên.
    private static readonly Dictionary<string, string> LoginPages = new()
    {
        ["tiktok"] = "https://www.tiktok.com/login",
        ["xiaohongshu"] = "https://www.xiaohongshu.com/explore",
        ["weibo"] = "https://weibo.com/",
        ["bilibili"] = "https://passport.bilibili.com/login",
        ["twitter"] = "https://x.com/login",
        ["threads"] = "https://www.threads.com/login"
    };

    // Cookie phiên đăng nhập (có nó mới coi là đã đăng nhập; hạn của nó là hạn phiên), theo thứ tự ưu tiên.
    private static readonly Dictionary<string, string[]> SessionCookies = new()
    {
        ["tiktok"] = ["sessionid"], ["douyin"] = ["sessionid"], ["youtube"] = ["__Secure-3PSID", "SID"], ["facebook"] = ["xs"],
        ["instagram"] = ["sessionid"], ["threads"] = ["sessionid"], ["twitter"] = ["auth_token"], ["bilibili"] = ["SESSDATA"],
        ["weibo"] = ["SUB"], ["xiaohongshu"] = ["web_session"], ["kuaishou"] = ["kuaishou.server.web_st", "userId"]
    };

    // Cookie chứa ID tài khoản (nền tảng không có thì bỏ qua).
    private static readonly Dictionary<string, string> AccountCookies = new()
    {
        ["facebook"] = "c_user", ["instagram"] = "ds_user_id", ["threads"] = "ds_user_id", ["twitter"] = "twid",
        ["bilibili"] = "DedeUserID", ["kuaishou"] = "userId"
    };

    // Một cửa sổ trình duyệt của app: người dùng đăng nhập mọi trang cần, app lấy cookie tất cả nền tảng cùng lúc.
    [RelayCommand(IncludeCancelCommand = true)]
    private async Task LoginAllAsync(CancellationToken ct)
    {
        if (IsCollectingLogin) return;
        IsCollectingLogin = true;
        try
        {
            using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(ct);
            lifetime.CancelAfter(TimeSpan.FromMinutes(30));
            var profile = string.IsNullOrWhiteSpace(LoginProfile) ? WebAccountSessions.DefaultLoginProfile : LoginProfile.Trim();
            var browser = IsAppBrowser ? WebAccountSessions.AppBrowser : LoginBrowser.Key;
            var profileArg = profile;
            if (!IsAppBrowser && !_systemProfiles.TryGetValue(profile, out profileArg!))
                throw new InvalidOperationException($"Chọn một hồ sơ của {LoginBrowser.Value} trong danh sách.");
            Status = $"Đang mở {(IsAppBrowser ? "trình duyệt đăng nhập" : LoginBrowser.Value)} (hồ sơ {profile})…";
            var startPages = PlatformRegistry.All
                .Where(p => p.Domains.Count > 0 && p.SecretNames.Contains(PlatformSecrets.Cookie))
                .Select(p => LoginPages.GetValueOrDefault(p.Id, "https://www." + p.Domains[0] + "/")).ToList();
            var cookies = await webSessions.LoginSessionAsync(browser, profileArg, startPages,
                message => dialogs.ConfirmAsync("Đăng nhập nền tảng", message, "Đã xong", "Huỷ"), lifetime.Token);

            var source = (IsAppBrowser ? "trình duyệt app" : LoginBrowser.Value) + " / " + profile;
            var saved = new List<string>();
            foreach (var info in PlatformRegistry.All)
            {
                if (info.Domains.Count == 0 || !info.SecretNames.Contains(PlatformSecrets.Cookie)) continue;
                // Một số nền tảng đặt cookie đăng nhập ở miền phụ trợ (YouTube ở google.com) nên gộp thêm cho khỏi sót.
                var domains = info.Id == "youtube" ? info.Domains.Concat(["google.com"]) : info.Domains;
                var matched = cookies
                    .Where(c => domains.Any(d => c.Domain.Equals(d, StringComparison.OrdinalIgnoreCase) || c.Domain.EndsWith("." + d, StringComparison.OrdinalIgnoreCase)))
                    .GroupBy(c => c.Name).Select(g => g.First()).ToList();
                if (matched.Count == 0) continue;
                var header = string.Join("; ", matched.Select(c => c.Name + "=" + c.Value));
                var login = SessionCookies.GetValueOrDefault(info.Id, []).Select(n => matched.FirstOrDefault(c => c.Name == n)).FirstOrDefault(c => c is not null);
                var account = AccountCookies.TryGetValue(info.Id, out var accountCookie)
                    ? Uri.UnescapeDataString(matched.FirstOrDefault(c => c.Name == accountCookie)?.Value ?? "").Trim('"')
                    : "";
                if (account.StartsWith("u=", StringComparison.Ordinal)) account = account[2..]; // twid của X dạng "u=<id>"
                var parts = new List<string>();
                if (account.Length > 0) parts.Add("ID " + account);
                if (SessionCookies.ContainsKey(info.Id))
                    parts.Add(login is null ? "chưa thấy cookie đăng nhập (có thể chưa đăng nhập)" : "có phiên đăng nhập");
                parts.Add($"{matched.Count} cookie");
                parts.Add("từ " + source);
                await sessions.SaveCollectedAsync(info.Id, header, string.Join(" · ", parts), login?.Expires, ct);
                saved.Add(info.Name + (account.Length > 0 ? $" (ID {account})" : "")
                    + (login is null && SessionCookies.ContainsKey(info.Id) ? " — chưa đăng nhập" : ""));
            }
            Status = saved.Count == 0
                ? "Chưa thấy cookie đăng nhập nền tảng nào. Hãy đăng nhập trong cửa sổ rồi bấm Đã xong."
                : $"Hồ sơ {profile}: đã lấy cookie và lưu mã hoá cho " + string.Join(", ", saved) + ". Không gồm mật khẩu hay API key/OAuth.";
            await LoadAsync();
            dialogs.Info("Lấy thông tin đăng nhập", Status);
        }
        catch (OperationCanceledException) { Status = "Đã dừng lấy thông tin."; }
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
        _ = ShowStoredValueAsync();
    }

    partial void OnSelectedSecretNameChanged(string? value) => _ = ShowStoredValueAsync();

    private int _valueRequest;

    // Hiện giá trị đang lưu của nền tảng/loại đang chọn để xem hoặc sửa.
    private async Task ShowStoredValueAsync()
    {
        var request = ++_valueRequest;
        var platform = Selected?.Id;
        var name = SelectedSecretName;
        var stored = platform is null || name is null ? null : await sessions.GetSecretAsync(platform, name);
        if (request == _valueRequest) Value = stored ?? "";
    }

    public async Task LoadAsync()
    {
        var selectedId = Selected?.Id;
        var list = await sessions.ListAsync();
        Rows.Clear();
        foreach (var s in list) Rows.Add(new PlatformRowView(s));
        Selected = Rows.FirstOrDefault(r => r.Id == selectedId) ?? Rows.FirstOrDefault();
        if (LoginBrowserList.Count == 0)
        {
            foreach (var b in WebAccountSessions.SystemBrowsers()) LoginBrowserList.Add(new(b, WebAccountSessions.SystemBrowserName(b)));
            LoginBrowserList.Add(new(WebAccountSessions.AppBrowser, "Trình duyệt riêng của app"));
            LoginBrowser = LoginBrowserList[0];
        }
        else RefreshLoginProfiles(LoginProfile);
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
