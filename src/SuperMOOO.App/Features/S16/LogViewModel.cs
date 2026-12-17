using System.IO;
using System.Collections.ObjectModel;
using SuperMOOO.App.Controls;
using SuperMOOO.Infrastructure.Logging;
using Serilog.Events;

namespace SuperMOOO.App.Features.S16;

[Service(ServiceLifetime.Transient)]
public sealed partial class LogViewModel(LogService logs, IDialogService dialogs) : ObservableObject
{
    public IReadOnlyList<LogEventLevel> Levels { get; } = [LogEventLevel.Debug, LogEventLevel.Information, LogEventLevel.Warning, LogEventLevel.Error];
    public ObservableCollection<string> Lines { get; } = [];

    [ObservableProperty]
    public partial LogEventLevel Level { get; set; } = LogEventLevel.Information;

    [ObservableProperty]
    public partial string? Status { get; set; }

    partial void OnLevelChanged(LogEventLevel value) => Refresh();

    [RelayCommand]
    public void Refresh()
    {
        // Dòng log trùng nội dung cùng giây là bình thường nên không có khoá riêng.
        var fresh = logs.Tail(500, Level).Select(line => $"{line.At.LocalDateTime:HH:mm:ss} [{line.Level}] {line.Message}").ToList();
        // Đuôi log chỉ dài thêm thì nối phần mới để giữ vị trí cuộn; đổi mức/file thì thay cả danh sách.
        var shift = Lines.Count == 0 ? -1 : fresh.IndexOf(Lines[^1]);
        while (shift >= 0 && shift < fresh.Count && !fresh.Take(shift + 1).SequenceEqual(Lines.Skip(Math.Max(0, Lines.Count - shift - 1)))) shift = fresh.IndexOf(Lines[^1], shift + 1);
        if (shift >= 0 && shift < fresh.Count)
        {
            foreach (var line in fresh.Skip(shift + 1)) Lines.Add(line);
            while (Lines.Count > 500) Lines.RemoveAt(0);
        }
        else if (!Lines.SequenceEqual(fresh))
        {
            Lines.Clear();
            foreach (var line in fresh) Lines.Add(line);
        }

        Status = $"{Lines.Count} dòng";
    }

    [RelayCommand]
    private void Clear()
    {
        logs.ClearBuffer();
        Refresh();
    }

    [RelayCommand]
    private async Task ExportAsync()
    {
        var path = dialogs.SaveFile("Lưu nhật ký", "Văn bản (*.txt)|*.txt|Log (*.log)|*.log", $"aivs-{DateTime.Now:yyyyMMdd-HHmmss}.log");
        if (path is null) return;
        try
        {
            await logs.ExportAsync(path);
            Status = $"Đã lưu {path}";
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            dialogs.Error(ex.Message);
        }
    }
}
