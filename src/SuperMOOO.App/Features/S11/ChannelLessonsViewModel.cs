using System.Collections.ObjectModel;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Abstractions;
using SuperMOOO.Core.Publishing;
using SuperMOOO.Workflows.Creator;

namespace SuperMOOO.App.Features.S11;

public sealed record LessonChannelOption(string Id, string Label);

public sealed record LessonRow(ChannelLesson Lesson)
{
    public string Id => Lesson.Id;
    public string Text => Lesson.Text;
    public string Evidence => Lesson.Evidence;
    public string Status => Lesson.Status switch
    {
        ChannelLessonStatuses.Approved => "Đã duyệt",
        ChannelLessonStatuses.Rejected => "Đã bỏ",
        _ => "Đề xuất"
    };
    public string Samples => $"{Lesson.SampleCount} video";
    public string Created => Lesson.CreatedUtc.ToLocalTime().ToString("dd/MM/yyyy HH:mm");
    public bool CanApprove => Lesson.Status != ChannelLessonStatuses.Approved;
    public bool CanReject => Lesson.Status != ChannelLessonStatuses.Rejected;
}

/// <summary>S11 tab "Bài học từ kênh": phân tích số liệu video đã đăng của một kênh, AI rút bài học (Đề xuất), người dùng Duyệt/Bỏ.</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class ChannelLessonsViewModel(ChannelLessonsService lessons, IDialogService dialogs) : ObservableObject
{
    public ObservableCollection<LessonChannelOption> Channels { get; } = [];
    public ObservableCollection<LessonRow> Lessons { get; } = [];

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(AnalyzeCommand))]
    public partial LessonChannelOption? SelectedChannel { get; set; }

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(AnalyzeCommand))]
    public partial bool IsBusy { get; set; }

    /// <summary>Số liệu dẫn chứng của lần phân tích gần nhất (mỗi dòng một ý).</summary>
    [ObservableProperty] public partial string Findings { get; set; } = "";
    [ObservableProperty] public partial string Info { get; set; } = "";

    partial void OnSelectedChannelChanged(LessonChannelOption? value)
    {
        Findings = "";
        Info = "";
        _ = ReloadLessonsAsync();
    }

    public async Task LoadAsync()
    {
        var keep = SelectedChannel?.Id;
        var channels = await lessons.ListChannelsAsync();
        Channels.Sync([.. channels.Select(d => new LessonChannelOption(d.DestinationId, $"{Labels.Term(d.Platform.ToString())} · {d.Title}"))],
            c => c.Id, c => c.Label);
        SelectedChannel = Channels.FirstOrDefault(c => c.Id == keep) ?? Channels.FirstOrDefault();
    }

    [RelayCommand]
    private async Task ReloadLessonsAsync()
    {
        var rows = SelectedChannel is { } c ? (await lessons.ListAsync(c.Id)).Select(l => new LessonRow(l)).ToList() : [];
        Lessons.Sync(rows, r => r.Id, r => (r.Status, r.Text, r.Evidence));
    }

    private bool CanAnalyze => SelectedChannel is not null && !IsBusy;

    [RelayCommand(CanExecute = nameof(CanAnalyze))]
    private async Task AnalyzeAsync()
    {
        if (SelectedChannel is not { } channel) return;
        IsBusy = true;
        Info = "Đang phân tích số liệu và nhờ AI tóm tắt…";
        try
        {
            var result = await lessons.AnalyzeAsync(channel.Id);
            Findings = string.Join("\n", result.Report.Findings.Select(f => "• " + f));
            Info = result.Report.Message + (result.Note is null ? "" : " " + result.Note);
            await ReloadLessonsAsync();
            if (result.Report.Enough)
                dialogs.Info("Bài học từ kênh", $"Đã đề xuất {result.Lessons.Count} bài học cho {channel.Label}. Duyệt bài nào muốn đưa vào kịch bản.");
        }
        catch (Exception ex) when (ex is KeyNotFoundException or InvalidOperationException or ArgumentException or System.Data.Common.DbException)
        {
            Info = "Lỗi: " + ex.Message;
            dialogs.Error(ex.Message);
        }
        finally
        {
            IsBusy = false;
        }
    }

    [RelayCommand]
    private Task ApproveAsync(LessonRow? row) => SetAsync(row, ChannelLessonStatuses.Approved);

    [RelayCommand]
    private Task RejectAsync(LessonRow? row) => SetAsync(row, ChannelLessonStatuses.Rejected);

    private async Task SetAsync(LessonRow? row, string status)
    {
        if (row is null) return;
        try
        {
            if (!await lessons.SetStatusAsync(row.Id, status)) dialogs.Error("Bài học không còn tồn tại.");
            await ReloadLessonsAsync();
        }
        catch (Exception ex) when (ex is ArgumentException or System.Data.Common.DbException)
        {
            dialogs.Error(ex.Message);
        }
    }
}
