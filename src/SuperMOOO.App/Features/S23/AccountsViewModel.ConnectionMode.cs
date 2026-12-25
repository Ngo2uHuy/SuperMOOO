using SuperMOOO.Core.Publishing;

namespace SuperMOOO.App.Features.S23;

public sealed partial class AccountsViewModel
{
    public IReadOnlyList<Opt> ConnectionModeOptions { get; } =
    [
        new(ConnectionModes.OAuth, "1 — API chính thức (OAuth)"),
        new(ConnectionModes.WebSession, "2 — Phiên web + HTTP (đang tích hợp upload)")
    ];

    [ObservableProperty]
    public partial string SelectedConnectionMode { get; set; } = ConnectionModes.OAuth;

    [RelayCommand]
    private Task SaveConnectionModeAsync() => Guard(async () =>
    {
        if (IsBusy) throw new InvalidOperationException("Chờ thao tác kết nối hiện tại hoàn tất.");
        var a = Require();
        var mode = SelectedConnectionMode;
        if (mode is not (ConnectionModes.OAuth or ConnectionModes.WebSession))
            throw new InvalidOperationException("Chọn phương án kết nối trong danh sách.");
        var connection = await _connections.GetAsync(a.Id, CancellationToken.None)
            ?? throw new InvalidOperationException("Tài khoản đã bị xoá.");
        if (mode == ConnectionModes.WebSession && !ConnectionModes.SupportsWebSession(connection.Platform))
            throw new InvalidOperationException("Phương án 2 hiện chỉ dành cho YouTube, Facebook và TikTok.");
        await _publishSettings.SetAsync(ConnectionModes.KeyPrefix + a.Id, mode, CancellationToken.None);
        // Đồng bộ kênh cần API nên phiên web dùng một đích đại diện; về phương án 1 thì chỉ ẩn (bài cũ vẫn tham chiếu).
        await _destinations.SetWebDestinationAsync(connection.Id, connection.Platform, ConnectionModes.WebDestinationTitle(connection),
            mode == ConnectionModes.WebSession, _clock.UtcNow, CancellationToken.None);
        Status = mode == ConnectionModes.WebSession
            ? ConnectionModes.WebUploadPending
            : "Đã chọn API chính thức. Thông tin OAuth đã lưu được giữ nguyên.";
        _dialogs.Info("Phương án kết nối", Status);
        await ReloadAccountsAsync(a.Id);
    });

    [RelayCommand(IncludeCancelCommand = true)]
    private Task CaptureWebDraftAsync(CancellationToken ct) => Guard(async () =>
    {
        if (IsBusy) return;
        var a = Require();
        if (await ConnectionModes.GetAsync(_publishSettings, a.Id, ct) != ConnectionModes.WebSession)
            throw new InvalidOperationException("Chọn và lưu phương án 2 trước khi ghi nhận bản nháp.");
        IsBusy = true;
        try { await LoginWebAsync(a, true, ct); }
        finally { IsBusy = false; }
    });

    private async Task LoginWebAsync(AccountRow account, bool capture, CancellationToken ct)
    {
        var step = 0;
        Status = "Đang mở trình duyệt cho phiên web…";
        using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(ct);
        lifetime.CancelAfter(TimeSpan.FromMinutes(20));
        Status = await _webSessions.LoginAsync(account.Id, capture, message =>
            _dialogs.ConfirmAsync("Phiên web — " + account.Name, message,
                ++step == 1 ? "Đã đăng nhập" : "Hoàn tất ghi nhận", "Huỷ"), lifetime.Token);
        _dialogs.Info("Phiên web", Status);
        await ReloadAccountsAsync(account.Id);
    }

    [RelayCommand(IncludeCancelCommand = true)]
    private Task CheckWebSessionAsync(CancellationToken ct) => Guard(async () =>
    {
        if (IsBusy) return;
        var a = Require();
        if (await ConnectionModes.GetAsync(_publishSettings, a.Id, ct) != ConnectionModes.WebSession)
            throw new InvalidOperationException("Chọn và lưu phương án 2 trước khi kiểm tra phiên HTTP.");
        IsBusy = true;
        try
        {
            Status = await _webSessions.CheckHttpAsync(a.Id, ct);
            _dialogs.Info("Phiên HTTP", Status);
        }
        finally { IsBusy = false; }
    });
}
