using System.Windows.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S02;

[Screen("S02", "Biên tập phụ đề", ScreenRegistry.Editing, 6)]
public partial class SubtitleEditorView : UserControl, IAsyncScreen
{
    public SubtitleEditorView(SubtitleEditorViewModel viewModel, MediaPreviewPane preview, ScreenJobsViewModel jobs)
    {
        InitializeComponent();
        ScreenJobs.Attach(jobs, JobOwner.Screen("S02"));
        viewModel.Initialize();
        DataContext = viewModel;
        preview.EmptyText = "Chọn video nguồn để xem trước.";
        preview.AllowExpand = false;
        PreviewHost.Content = preview;
        preview.TimeChanged += (_, seconds) => viewModel.Playhead = seconds;
        viewModel.SeekRequested += (_, seconds) => preview.Seek(seconds);
        viewModel.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(SubtitleEditorViewModel.SourceVideo) && viewModel.HasPreview) preview.Open(viewModel.SourceVideo);
        };
    }

    public Task WhenLoadedAsync() => Task.CompletedTask;
}
