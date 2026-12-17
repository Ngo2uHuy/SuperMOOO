using System.Collections.ObjectModel;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S15;

/// <summary>Một mục ở ô lọc "Màn / loại": job của một màn (owner) hoặc một loại job (tiền tố type).</summary>
public sealed record JobScope(string Label, string? Owner = null, string? TypePrefix = null)
{
    public bool Matches(string type, string? owner) =>
        Owner is null && TypePrefix is null
        || Owner is not null && owner == Owner
        || TypePrefix is not null && type.StartsWith(TypePrefix, StringComparison.Ordinal);
}

[Service(ServiceLifetime.Transient)]
public sealed partial class JobsViewModel : ObservableObject
{
    public const string AllStatuses = "Tất cả";

    private readonly IJobQueue _queue;
    private readonly IDialogService _dialogs;
    private readonly SynchronizationContext? _ui = SynchronizationContext.Current;
    private CancellationTokenSource? _watch;

    private readonly List<JobRow> _all = [];

    public JobsViewModel(IJobQueue queue, IDialogService dialogs, ScreenRegistry screens)
    {
        _queue = queue;
        _dialogs = dialogs;
        Scopes =
        [
            new JobScope("Tất cả màn và loại"),
            .. screens.All.Where(s => s.Id is not ("S00" or "S15" or "S16")).Select(s => new JobScope("Màn " + s.Display, Owner: JobOwner.Screen(s.Id))),
            .. new[] { JobTypes.Pipeline, JobTypes.Download, JobTypes.Crawl, JobTypes.Publish, JobTypes.ReupPoll, JobTypes.WatchCheck }
                .Select(t => new JobScope("Loại " + Labels.Term(t), TypePrefix: t))
        ];
        Scope = Scopes[0];
    }

    public IReadOnlyList<JobScope> Scopes { get; }

    public IReadOnlyList<string> StatusFilters { get; } = [AllStatuses, .. Enum.GetNames<JobStatus>()];
    public ObservableCollection<JobRow> Jobs { get; } = [];

    [ObservableProperty]
    public partial string StatusFilter { get; set; } = AllStatuses;

    [ObservableProperty]
    public partial JobScope Scope { get; set; }

    [ObservableProperty]
    public partial string SearchText { get; set; } = "";

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(CancelCommand), nameof(RetryCommand), nameof(RetryFromStartCommand), nameof(OpenResultCommand), nameof(OpenFolderCommand))]
    public partial JobRow? Selected { get; set; }

    [ObservableProperty]
    public partial string Detail { get; set; } = "";

    /// <summary>Mở từ ô số liệu ở Tổng quan: id là tên trạng thái (vd. Failed, Queued).</summary>
    public void ApplyStatusFilter(string status)
    {
        if (StatusFilters.Contains(status)) StatusFilter = status;
    }

    partial void OnStatusFilterChanged(string value) => _ = LoadAsync();

    partial void OnScopeChanged(JobScope value) => _ = LoadAsync();

    partial void OnSearchTextChanged(string value) => Rebuild();

    partial void OnSelectedChanged(JobRow? value) => Detail = value is null ? "" : Describe(value.Snapshot);

    public async Task LoadAsync()
    {
        var statuses = StatusFilter == AllStatuses ? null : new[] { Enum.Parse<JobStatus>(StatusFilter) };
        var jobs = await _queue.ListAsync(new JobQuery(Statuses: statuses, Owner: Scope.Owner, TypePrefix: Scope.TypePrefix));
        var byId = _all.ToDictionary(r => r.Id);
        _all.Clear();
        foreach (var job in jobs)
        {
            // Giữ nguyên JobRow cũ để lựa chọn và cuộn của bảng không bị đặt lại.
            if (byId.TryGetValue(job.Id, out var row)) row.Snapshot = job;
            else row = new JobRow(job);
            _all.Add(row);
        }

        Rebuild();
    }

    /// <summary>Bắt đầu theo dõi thay đổi trạng thái; gọi lại khi màn hiện lại.</summary>
    public void StartWatching()
    {
        StopWatching();
        _watch = new CancellationTokenSource();
        _ = WatchAsync(_watch.Token);
    }

    public void StopWatching()
    {
        _watch?.Cancel();
        _watch = null;
    }

    [RelayCommand(CanExecute = nameof(CanCancel))]
    private async Task CancelAsync()
    {
        if (Selected is { } row) await Guard(() => _queue.CancelAsync(row.Id));
    }

    [RelayCommand(CanExecute = nameof(CanRetry))]
    private async Task RetryAsync()
    {
        if (Selected is { } row) await Guard(() => _queue.RetryAsync(row.Id, resumeFromFailedStep: true));
    }

    [RelayCommand(CanExecute = nameof(CanRetry))]
    private async Task RetryFromStartAsync()
    {
        if (Selected is { } row) await Guard(() => _queue.RetryAsync(row.Id, resumeFromFailedStep: false));
    }

    [RelayCommand]
    private Task RefreshAsync() => LoadAsync();

    [RelayCommand(CanExecute = nameof(CanRetryAll))]
    private Task RetryAllFailedAsync() =>
        JobActions.RetryFailedAsync(_queue, _dialogs, Jobs.Where(j => JobActions.IsFailed(j.Status)).Select(j => j.Id));

    [RelayCommand(CanExecute = nameof(CanCancelAll))]
    private Task CancelAllAsync() =>
        JobActions.CancelActiveAsync(_queue, _dialogs, Jobs.Where(j => JobActions.IsActive(j.Status)).Select(j => j.Id).ToList(), " trong danh sách đang hiện");

    [RelayCommand(CanExecute = nameof(CanOpenResult))]
    private void OpenResult()
    {
        if (ResultPath() is { } path) JobActions.OpenPath(path, _dialogs);
    }

    [RelayCommand(CanExecute = nameof(CanOpenResult))]
    private void OpenFolder()
    {
        if (ResultPath() is { } path) JobActions.OpenPath("/select,\"" + path + "\"", _dialogs);
    }

    private string? ResultPath() =>
        Selected is { Status: JobStatus.Succeeded } row && ScreenJobsViewModel.OutputOf(row.Snapshot) is { } path && System.IO.File.Exists(path) ? path : null;

    private bool CanOpenResult() => ResultPath() is not null;

    private bool CanRetryAll() => Jobs.Any(j => JobActions.IsFailed(j.Status));

    private bool CanCancelAll() => Jobs.Any(j => JobActions.IsActive(j.Status));

    private bool Passes(JobRow row) =>
        string.IsNullOrWhiteSpace(SearchText) || ComboSearch.Fold(row.Title).Contains(ComboSearch.Fold(SearchText.Trim()), StringComparison.Ordinal);

    private void Rebuild()
    {
        Jobs.Sync(_all.Where(Passes).ToList(), r => r.Id, r => r.Snapshot);
        RetryAllFailedCommand.NotifyCanExecuteChanged();
        CancelAllCommand.NotifyCanExecuteChanged();
    }

    private bool CanCancel() => Selected?.Status is JobStatus.Queued or JobStatus.Running or JobStatus.WaitingManualRetry;

    private bool CanRetry() => Selected?.Status is JobStatus.Failed or JobStatus.Cancelled or JobStatus.WaitingManualRetry;

    private async Task Guard(Func<Task> action)
    {
        try
        {
            await action();
        }
        catch (InvalidOperationException ex)
        {
            _dialogs.Error(ex.Message);
        }
    }

    private async Task WatchAsync(CancellationToken ct)
    {
        try
        {
            await foreach (var snapshot in _queue.WatchAsync(null, ct))
                await PostAsync(() => Apply(snapshot), ct);
        }
        catch (OperationCanceledException)
        {
            // dừng theo dõi khi rời màn
        }
    }

    public void Apply(JobSnapshot snapshot)
    {
        var row = _all.FirstOrDefault(j => j.Id == snapshot.Id);
        if (row is not null) row.Snapshot = snapshot;
        else if (Scope.Matches(snapshot.Type, snapshot.Owner) && (StatusFilter == AllStatuses || StatusFilter == snapshot.Status.ToString()))
            _all.Insert(0, new JobRow(snapshot));
        Rebuild();

        if (Selected?.Id == snapshot.Id)
        {
            Detail = Describe(snapshot);
            CancelCommand.NotifyCanExecuteChanged();
            RetryCommand.NotifyCanExecuteChanged();
            RetryFromStartCommand.NotifyCanExecuteChanged();
            OpenResultCommand.NotifyCanExecuteChanged();
            OpenFolderCommand.NotifyCanExecuteChanged();
        }
    }

    private Task PostAsync(Action action, CancellationToken ct)
    {
        if (_ui is null) { ct.ThrowIfCancellationRequested(); action(); return Task.CompletedTask; }
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        _ui.Post(_ =>
        {
            if (ct.IsCancellationRequested) { done.TrySetCanceled(ct); return; }
            try { action(); done.TrySetResult(); }
            catch (Exception e) { done.TrySetException(e); }
        }, null);
        return done.Task.WaitAsync(ct);
    }

    private static readonly System.Text.Json.JsonSerializerOptions ResultJson = new() { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    private static string Describe(JobSnapshot job)
    {
        var lines = new List<string> { $"{job.Title} ({Labels.Term(job.Type)}) · {Labels.Job(job.Status)} · lần chạy {job.Attempts}" };
        if (job.Error is not null) lines.Add($"Lỗi: {job.Error}");
        lines.AddRange(job.Steps.Select(s => $"  {s.Index + 1}. {s.StepId} [{Labels.Term(s.Kind)}] {Labels.Job(s.Status)}{(s.Error is null ? "" : " — " + s.Error)}"));
        if (job.Result is not null) lines.Add($"Kết quả: {job.Result.ToJsonString(ResultJson)}");
        return string.Join(Environment.NewLine, lines);
    }
}
