using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Controls;

/// <summary>Thao tác hàng loạt/mở file dùng chung cho khung tác vụ của từng màn và màn Tác vụ (S15).</summary>
public static class JobActions
{
    public static bool IsActive(JobStatus status) => status is JobStatus.Queued or JobStatus.Running or JobStatus.WaitingManualRetry;

    public static bool IsFailed(JobStatus status) => status is JobStatus.Failed or JobStatus.WaitingManualRetry;

    /// <summary>Mở file bằng chương trình mặc định; tham số "/select,..." thì mở Explorer chọn sẵn file.</summary>
    public static void OpenPath(string? target, IDialogService dialogs)
    {
        if (string.IsNullOrEmpty(target)) return;
        try
        {
            if (target.StartsWith("/select,", StringComparison.Ordinal)) System.Diagnostics.Process.Start("explorer.exe", target);
            else System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(target) { UseShellExecute = true });
        }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            dialogs.Error("Không mở được: " + ex.Message);
        }
    }

    public static async Task RetryFailedAsync(IJobQueue queue, IDialogService dialogs, IEnumerable<string> jobIds)
    {
        foreach (var id in jobIds.ToList())
            await Guard(dialogs, () => queue.RetryAsync(id, resumeFromFailedStep: true));
    }

    /// <summary>Hỏi xác nhận rồi huỷ mọi job đang chạy/chờ; <paramref name="scope"/> ghép vào câu hỏi (vd. "của màn này").</summary>
    public static async Task CancelActiveAsync(IJobQueue queue, IDialogService dialogs, IReadOnlyCollection<string> jobIds, string scope)
    {
        if (jobIds.Count == 0 || !await dialogs.ConfirmAsync("Huỷ tất cả tác vụ", $"Huỷ {jobIds.Count} tác vụ đang chạy/chờ{scope}?", "Huỷ tác vụ", "Giữ lại")) return;
        foreach (var id in jobIds)
            await Guard(dialogs, () => queue.CancelAsync(id));
    }

    private static async Task Guard(IDialogService dialogs, Func<Task> action)
    {
        try
        {
            await action();
        }
        catch (InvalidOperationException ex)
        {
            dialogs.Error(ex.Message);
        }
    }
}
