using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Globalization;
using System.Windows.Data;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Social.Download;
using SuperMOOO.Social.Platforms;

namespace SuperMOOO.App.Features.S09;

public sealed partial class DownloadViewModel
{
    private readonly HashSet<string> _urls = new(StringComparer.OrdinalIgnoreCase);
    private ICollectionView? _rowsView;
    private CancellationTokenSource? _bg;
    private IReadOnlyList<CommentRecord> _lastComments = [];
    private string _lastCommentsPlatform = "";
    private bool _bulk;

    public ObservableCollection<ResultRow> Rows { get; } = [];

    public ICollectionView RowsView
    {
        get
        {
            if (_rowsView is null)
            {
                Rows.CollectionChanged += (_, _) => OnRowsChanged();
                _rowsView = CollectionViewSource.GetDefaultView(Rows);
                _rowsView.Filter = o => o is ResultRow row && Matches(row);
            }

            return _rowsView;
        }
    }

    [ObservableProperty]
    public partial string FilterText { get; set; } = "";

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(DownloadLabel), nameof(SelectedText))]
    [NotifyCanExecuteChangedFor(nameof(DownloadSelectedCommand), nameof(SaveToLibraryCommand), nameof(GetCommentsCommand))]
    public partial int SelectedCount { get; set; }

    [ObservableProperty]
    public partial bool HasComments { get; set; }

    public string ResultsHeader => $"Kết quả ({Rows.Count})";
    public string SelectedText => $"Đã chọn {SelectedCount}/{Rows.Count}";
    public string DownloadLabel => SelectedCount > 0 ? $"Tải {SelectedCount} mục" : "Tải mục đã chọn";

    partial void OnFilterTextChanged(string value) => RowsView.Refresh();

    partial void OnHasCommentsChanged(bool value) => ExportCommentsCommand.NotifyCanExecuteChanged();

    private bool Matches(ResultRow row)
    {
        var text = FilterText.Trim();
        return text.Length == 0
            || row.DisplayTitle.Contains(text, StringComparison.OrdinalIgnoreCase)
            || row.AuthorText.Contains(text, StringComparison.OrdinalIgnoreCase)
            || row.PlatformName.Contains(text, StringComparison.OrdinalIgnoreCase)
            || row.Url.Contains(text, StringComparison.OrdinalIgnoreCase);
    }

    private void OnRowsChanged()
    {
        OnPropertyChanged(nameof(ResultsHeader));
        OnPropertyChanged(nameof(SelectedText));
        SelectAllEntriesCommand.NotifyCanExecuteChanged();
        ClearEntriesCommand.NotifyCanExecuteChanged();
        ExportExcelCommand.NotifyCanExecuteChanged();
    }

    private void OnRowChecked()
    {
        if (!_bulk) UpdateSelection();
    }

    private void UpdateSelection() => SelectedCount = Rows.Count(r => r.IsChecked);

    private CancellationToken Background() => (_bg ??= new CancellationTokenSource()).Token;

    private void ClearRows()
    {
        _bg?.Cancel();
        _bg = null;
        foreach (var row in Rows) row.CheckedChanged -= OnRowChecked;
        Rows.Clear();
        _urls.Clear();
        UpdateSelection();
    }

    // Khử trùng theo URL; lượt mới thay bảng (trừ khi "Giữ kết quả cũ") ngay khi có mục đầu tiên để lỗi hoàn toàn không làm mất bảng cũ.
    private List<ResultRow> AddRows(IReadOnlyList<ResultRow> rows)
    {
        if (_replacePending && rows.Count > 0)
        {
            _replacePending = false;
            ClearRows();
        }

        var fresh = new List<ResultRow>();
        foreach (var row in rows)
        {
            if (!_urls.Add(row.Url)) continue;
            row.CheckedChanged += OnRowChecked;
            Rows.Add(row);
            fresh.Add(row);
        }

        _ = LoadThumbsAsync(fresh, Background());
        return fresh;
    }

    private async Task LoadThumbsAsync(IReadOnlyList<ResultRow> rows, CancellationToken ct)
    {
        await Task.WhenAll(rows.Where(r => r.ThumbnailUrl is not null).Take(100).Select(async row =>
        {
            var image = await thumbnails.LoadAsync(row.ThumbnailUrl!);
            if (!ct.IsCancellationRequested) row.Thumb = image;
        }));
    }

    // Liên kết đơn hiện ngay với tiêu đề tạm là URL, thông tin lấy nền tối đa 4 song song; lỗi thì giữ nguyên dòng.
    private async Task FillInfoAsync(IReadOnlyList<ResultRow> rows, CancellationToken ct)
    {
        using var gate = new SemaphoreSlim(4);
        await Task.WhenAll(rows.Select(async row =>
        {
            try
            {
                await gate.WaitAsync(ct);
                try
                {
                    var info = await downloader.GetInfoAsync(row.Url, ct);
                    row.Title = info.Title ?? row.Title;
                    row.Author = info.Author;
                    row.DurationValue = info.Duration;
                    row.ThumbnailUrl = info.ThumbnailUrl;
                    row.ExternalId = info.Id;
                    if (row.Platform.Length == 0) row.Platform = PlatformRegistry.NormalizeId(info.Platform) ?? "";
                    row.Touch();
                }
                finally
                {
                    gate.Release();
                }

                if (row.ThumbnailUrl is not null && await thumbnails.LoadAsync(row.ThumbnailUrl) is { } image && !ct.IsCancellationRequested) row.Thumb = image;
            }
            catch (Exception)
            {
                // thiếu thông tin nền (hoặc đã huỷ) không ảnh hưởng việc tải
            }
        }));
    }

    private List<ResultRow> Visible() => [.. RowsView.Cast<ResultRow>()];

    private List<ResultRow> Checked() => [.. Rows.Where(r => r.IsChecked)];

    private bool HasRows() => Rows.Count > 0;

    [RelayCommand(CanExecute = nameof(HasRows))]
    private void SelectAllEntries()
    {
        _bulk = true;
        foreach (var row in Visible()) row.IsChecked = true;
        _bulk = false;
        UpdateSelection();
    }

    [RelayCommand(CanExecute = nameof(HasRows))]
    private void ClearEntries()
    {
        _bulk = true;
        foreach (var row in Rows) row.IsChecked = false;
        _bulk = false;
        UpdateSelection();
    }

    /// <summary>Space trên bảng: đảo tick các dòng đang chọn theo dòng đầu.</summary>
    public void ToggleRows(IEnumerable<ResultRow> rows)
    {
        var list = rows.ToList();
        if (list.Count == 0) return;
        var value = !list[0].IsChecked;
        _bulk = true;
        foreach (var row in list) row.IsChecked = value;
        _bulk = false;
        UpdateSelection();
    }

    [RelayCommand]
    private void ClearFilter() => FilterText = "";

    [RelayCommand]
    private Task OpenLinkAsync(ResultRow? row) => Guard(() =>
    {
        if (row is not null && Uri.TryCreate(row.Url, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https") shell.OpenUrl(row.Url);
        return Task.CompletedTask;
    });

    [RelayCommand]
    private Task CopyLinkAsync(ResultRow? row) => Guard(() =>
    {
        if (row is null) return Task.CompletedTask;
        System.Windows.Clipboard.SetText(row.Url);
        dialogs.Info("Sao chép liên kết", "Đã sao chép liên kết.");
        return Task.CompletedTask;
    });

    [RelayCommand(CanExecute = nameof(HasSelection))]
    private Task DownloadSelectedAsync() => EnqueueAsync(Checked());

    [RelayCommand]
    private Task DownloadRowAsync(ResultRow? row) => EnqueueAsync(row is null ? [] : [row]);

    private bool HasSelection() => SelectedCount > 0;

    private Task EnqueueAsync(IReadOnlyList<ResultRow> rows) => Guard(async () =>
    {
        if (rows.Count == 0) throw new ArgumentException("Chọn ít nhất một mục để tải.");
        using var owner = JobOwner.Begin(JobOwner.Screen("S09"));
        var ids = await batch.EnqueueAsync(new BatchDownloadRequest(rows.Select(r => r.Url).ToList(), SelectedFormat, NoWatermark, FolderText));
        dialogs.Info("Đã đưa vào hàng đợi", $"Đã đưa {ids.Count} mục vào hàng đợi tải (theo dõi ở khung Tác vụ bên dưới).");
    });

    [RelayCommand(CanExecute = nameof(HasRows))]
    private Task ExportExcelAsync() => Guard(async () =>
    {
        var rows = Checked() is { Count: > 0 } ticked ? ticked : Visible();
        var path = dialogs.SaveFile("Xuất danh sách video", TableFilter, $"Video_{DateTime.Now:yyyyMMdd_HHmmss}.xlsx");
        if (path is null) return;
        string[] columns = ["STT", "Tiêu đề", "Nền tảng", "Kênh / tác giả", "Ngày đăng", "Lượt xem", "Thích", "Bình luận", "Thời lượng", "Liên kết"];
        var table = rows.Select((r, i) => (IReadOnlyList<string>)
        [
            (i + 1).ToString(CultureInfo.InvariantCulture), r.DisplayTitle, r.PlatformName, r.AuthorText, r.Published,
            r.ViewCount?.ToString(CultureInfo.InvariantCulture) ?? "", r.LikeCount?.ToString(CultureInfo.InvariantCulture) ?? "",
            r.CommentCount?.ToString(CultureInfo.InvariantCulture) ?? "", r.Duration, r.Url
        ]).ToList();
        await exporter.ExportTableAsync(columns, table, path, "Video");
        dialogs.Info("Xuất Excel", $"Đã xuất {rows.Count} dòng: {path}");
    });

    // Dòng từ crawl đã có content id; dòng từ danh sách yt-dlp/liên kết đơn thì ghi mới (upsert theo nền tảng + id ngoài) rồi đánh dấu thư viện.
    [RelayCommand(CanExecute = nameof(HasSelection))]
    private Task SaveToLibraryAsync() => Guard(async () =>
    {
        var rows = Checked();
        foreach (var row in rows)
        {
            if (row.ContentId == 0) row.ContentId = await content.UpsertAsync(row.ToContentItem());
            await content.SetInLibraryAsync(row.ContentId, true);
        }

        dialogs.Info("Lưu vào thư viện", $"Đã lưu {rows.Count} mục vào Thư viện (S12).");
    });

    private bool CanComment() => !IsRunning && SelectedCount > 0;

    [RelayCommand(CanExecute = nameof(CanComment))]
    private Task GetCommentsAsync() => CommentsAsync(Checked());

    [RelayCommand(CanExecute = nameof(CanCommentRow))]
    private Task GetCommentsRowAsync(ResultRow? row) => CommentsAsync(row is null ? [] : [row]);

    private bool CanCommentRow(ResultRow? row) => !IsRunning;

    private async Task CommentsAsync(IReadOnlyList<ResultRow> rows)
    {
        if (rows.Count == 0) return;
        _run = new CancellationTokenSource();
        IsRunning = true;
        RunProgress = 0;
        var max = Math.Clamp(MaxComments, 1, 20000);
        var all = new List<CommentRecord>();
        var errors = new List<string>();
        var done = 0;
        try
        {
            for (var i = 0; i < rows.Count; i++)
            {
                _run.Token.ThrowIfCancellationRequested();
                var start = (double)i / rows.Count;
                var span = 1.0 / rows.Count;
                Status = $"Bình luận ({i + 1}/{rows.Count}) {Short(rows[i].DisplayTitle)}";
                RunProgress = start * 100;
                var progress = new Progress<ProgressInfo>(p =>
                {
                    if (p.Fraction >= 0) RunProgress = (start + span * Math.Clamp(p.Fraction, 0, 1)) * 100;
                });
                try
                {
                    var result = await comments.CrawlAsync(rows[i].Url, max, progress, _run.Token);
                    all.AddRange(result.Comments);
                    done++;
                }
                catch (OperationCanceledException)
                {
                    throw;
                }
                catch (Exception ex)
                {
                    errors.Add($"{Short(rows[i].DisplayTitle)}: {ex.Message}");
                }
            }
        }
        catch (OperationCanceledException)
        {
            dialogs.Info("Lấy bình luận", "Đã huỷ; các mục đã lấy xong vẫn được lưu ở chiến dịch.");
        }
        finally
        {
            IsRunning = false;
            Status = null;
        }

        if (all.Count > 0)
        {
            _lastComments = all;
            _lastCommentsPlatform = rows.Select(r => r.PlatformName).Distinct().Count() == 1 ? rows[0].PlatformName : "Nhiều nền tảng";
            HasComments = true;
            dialogs.Info("Lấy bình luận", $"Đã lấy {all.Count:N0} bình luận từ {done} mục. Xem phân tích ở S12 > Chiến dịch hoặc bấm Xuất bình luận.");
        }

        if (errors.Count > 0) dialogs.Error(string.Join(Environment.NewLine, errors.Take(5)));
    }

    [RelayCommand(CanExecute = nameof(HasComments))]
    private Task ExportCommentsAsync() => Guard(async () =>
    {
        var path = dialogs.SaveFile("Xuất bình luận", TableFilter, $"BinhLuan_{DateTime.Now:yyyyMMdd_HHmmss}.xlsx");
        if (path is null) return;
        await exporter.ExportCommentsAsync(_lastComments, _lastCommentsPlatform, path);
        dialogs.Info("Xuất bình luận", $"Đã xuất {_lastComments.Count:N0} bình luận: {path}");
    });
}
