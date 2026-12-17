using System.IO;
using System.Collections.ObjectModel;
using SuperMOOO.App.Controls;

namespace SuperMOOO.App.Features.S09;

public sealed partial class DownloadViewModel
{
    public ObservableCollection<HistoryRow> History { get; } = [];

    [ObservableProperty]
    public partial HistoryRow? Selected { get; set; }

    public string HistoryHeader => $"Kho file đã tải ({History.Count})";

    [RelayCommand]
    private async Task RefreshAsync()
    {
        var rows = await library.HistoryAsync();
        var checkedPaths = History.Where(r => r.IsChecked).Select(r => r.Path).ToHashSet(StringComparer.OrdinalIgnoreCase);
        var selectedPath = Selected?.Path;
        History.Sync([.. rows.Select(row => new HistoryRow(row) { IsChecked = checkedPaths.Contains(row.Path) })], r => r.Path, r => r.File);
        Selected = History.FirstOrDefault(r => string.Equals(r.Path, selectedPath, StringComparison.OrdinalIgnoreCase));
        OnPropertyChanged(nameof(HistoryHeader));
    }

    [RelayCommand]
    private Task OpenSelectedAsync() => Guard(() =>
    {
        if (Selected is { } row) shell.OpenFile(row.Path);
        return Task.CompletedTask;
    });

    [RelayCommand]
    private void SelectAllHistory()
    {
        foreach (var row in History) row.IsChecked = true;
    }

    [RelayCommand]
    private void ClearHistorySelection()
    {
        foreach (var row in History) row.IsChecked = false;
    }

    private HistoryRow[] SelectedHistory()
    {
        var rows = History.Where(r => r.IsChecked).ToArray();
        return rows.Length > 0 ? rows : Selected is { } row ? [row] : [];
    }

    [RelayCommand]
    private Task OpenHistoryAsync(HistoryRow? row) => Guard(() =>
    {
        if (row is not null) shell.OpenFile(row.Path);
        return Task.CompletedTask;
    });

    [RelayCommand]
    private Task CopyHistoryPathAsync(HistoryRow? row) => CopyPathsAsync(row is null ? [] : [row]);

    [RelayCommand]
    private Task CopySelectedPathsAsync() => CopyPathsAsync(SelectedHistory());

    private Task CopyPathsAsync(HistoryRow[] rows) => Guard(() =>
    {
        if (rows.Length > 0)
        {
            System.Windows.Clipboard.SetText(string.Join(Environment.NewLine, rows.Select(r => r.Path)));
            dialogs.Info("Sao chép đường dẫn", $"Đã sao chép đường dẫn của {rows.Length} file.");
        }
        return Task.CompletedTask;
    });

    [RelayCommand]
    private Task DeleteHistoryAsync(HistoryRow? row) => DeleteRowsAsync(row is null ? [] : [row]);

    [RelayCommand]
    private Task DeleteSelectedAsync() => DeleteRowsAsync(SelectedHistory());

    private Task DeleteRowsAsync(HistoryRow[] rows) => Guard(async () =>
    {
        if (rows.Length == 0) return;
        var names = string.Join(Environment.NewLine, rows.Take(10).Select(r => r.Name));
        if (rows.Length > 10) names += $"\n… và {rows.Length - 10} file khác";
        if (!await dialogs.ConfirmAsync("Xoá file", $"Xoá {rows.Length} file khỏi ổ đĩa? Không thể hoàn tác.\n\n{names}")) return;
        var errors = new List<string>();
        var deleted = 0;
        foreach (var row in rows)
        {
            try
            {
                await library.DeleteAsync(row.Path);
                History.Remove(row);
                if (Selected == row) Selected = null;
                deleted++;
            }
            catch (Exception ex) when (ex is ArgumentException or IOException or UnauthorizedAccessException)
            {
                errors.Add($"{row.Name}: {ex.Message}");
            }
        }

        OnPropertyChanged(nameof(HistoryHeader));
        if (deleted > 0) dialogs.Info("Xoá file", $"Đã xoá {deleted}/{rows.Length} file khỏi kho.");
        if (errors.Count > 0) dialogs.Error(string.Join(Environment.NewLine, errors));
    });
}
