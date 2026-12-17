using System.Windows;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using SuperMOOO.App.Controls;
using SuperMOOO.Core;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Shell;

/// <summary>
/// Báo khi tác vụ chạy từ 2 phút trở lên xong hoặc lỗi: toast trong app khi cửa sổ đang hiện, DesktopToast khi ẩn xuống khay/thu nhỏ, và Telegram nếu đã cấu hình.
/// WPF-UI 4.3 NotifyIcon không có balloon nên phải tự vẽ cửa sổ thông báo. Job nền chu kỳ (poll, kiểm tra theo dõi) bị loại ngay ở bộ lọc watch để không đọc DB mỗi lần chúng đổi.
/// </summary>
[Service]
public sealed class LongJobNotifier(IJobQueue queue, IDialogService dialogs, INotifier notifier, ISettingsStore settings, ILogger<LongJobNotifier> log) : IHostedService
{
    private static readonly TimeSpan MinDuration = TimeSpan.FromMinutes(2);

    // JobSnapshot không có ParentId/StartedAt (job con không được xếp qua ParentId nên mọi job đều cấp cao nhất); thời điểm bắt đầu lấy từ lần đầu thấy Running, tránh tính cả thời gian chờ hàng.
    private readonly Dictionary<string, DateTimeOffset> _started = [];
    private CancellationTokenSource? _cts;

    public Task StartAsync(CancellationToken cancellationToken)
    {
        _cts = new CancellationTokenSource();
        _ = Task.Run(() => WatchAsync(_cts.Token), CancellationToken.None);
        return Task.CompletedTask;
    }

    public Task StopAsync(CancellationToken cancellationToken)
    {
        _cts?.Cancel();
        return Task.CompletedTask;
    }

    private async Task WatchAsync(CancellationToken ct)
    {
        try
        {
            await foreach (var job in queue.WatchAsync(null, (type, _) => type is not (JobTypes.ReupPoll or JobTypes.WatchCheck), ct))
                await HandleAsync(job, ct);
        }
        catch (OperationCanceledException)
        {
            // dừng cùng host
        }
        catch (Exception ex)
        {
            log.LogError(ex, "Bộ báo tác vụ dài dừng bất thường");
        }
    }

    private async Task HandleAsync(JobSnapshot job, CancellationToken ct)
    {
        if (job.Status == JobStatus.Running)
        {
            _started.TryAdd(job.Id, DateTimeOffset.UtcNow);
            return;
        }

        if (job.Status is not (JobStatus.Succeeded or JobStatus.Failed or JobStatus.WaitingManualRetry))
        {
            if (job.Status != JobStatus.Queued) _started.Remove(job.Id);
            return;
        }

        var begin = _started.Remove(job.Id, out var seen) ? seen : job.CreatedAt;
        if (DateTimeOffset.UtcNow - begin < MinDuration) return;
        if (!settings.Get<BackgroundSettings>("background").NotifyLongJobs) return;

        var failed = job.Status != JobStatus.Succeeded;
        var title = failed ? "Tác vụ lỗi" : "Tác vụ đã xong";
        var message = failed
            ? $"{job.Title}: {Shorten(ErrorText.Clean(job.Error ?? job.Message ?? Labels.Job(job.Status)))}"
            : job.Title;

        Application.Current?.Dispatcher.BeginInvoke(() =>
        {
            var visible = Application.Current.Windows.OfType<Window>().Any(w => w is MainWindow && w.IsVisible && w.WindowState != WindowState.Minimized);
            if (!visible) DesktopToast.Show(title, message, !failed, job.Owner is { } o && o.StartsWith("screen:") ? o["screen:".Length..] : null);
            else if (failed) dialogs.Error(message);
            else dialogs.Info(title, message);
        });

        try
        {
            await notifier.SendAsync($"{title}: {message}", ct);
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            log.LogWarning(ex, "Không gửi được thông báo Telegram cho tác vụ {JobId}", job.Id);
        }
    }

    private static string Shorten(string text) => text.Length <= 200 ? text : text[..200] + "…";
}
