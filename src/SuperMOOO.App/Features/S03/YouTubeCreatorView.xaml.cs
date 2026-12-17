using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S03;

[Screen("S03", "Video YouTube & Talkshow", ScreenRegistry.Creative, 1)]
public partial class YouTubeCreatorView : UserControl, IAsyncScreen
{
    private Task _load = Task.CompletedTask;

    public YouTubeCreatorView(CreatorViewModel viewModel, MediaPreviewPane youTubeClip, MediaPreviewPane talkClip, ScreenJobsViewModel jobs)
    {
        InitializeComponent();
        ScreenJobs.Attach(jobs, JobOwner.Screen("S03"));
        DataContext = viewModel;
        youTubeClip.EmptyText = "Video YouTube sẽ phát được ở đây khi dựng xong.";
        ClipHost.Content = youTubeClip;
        viewModel.YouTube.ResultReady += (_, path) => youTubeClip.Open(path);
        Talk.Attach(viewModel.Talkshow, talkClip);
        // Một khung tác vụ chung cho hai tab: job talkshow có tiêu đề "Talkshow: …" (TalkshowService).
        jobs.ResultSelected += (job, path) =>
        {
            if (job.Title.StartsWith("Talkshow:", StringComparison.Ordinal)) viewModel.Talkshow.ShowResult(path);
            else viewModel.YouTube.ShowResult(path);
        };
        Loaded += OnLoaded;
    }

    public Task WhenLoadedAsync() => _load;

    private CreatorViewModel ViewModel => (CreatorViewModel)DataContext;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        Loaded -= OnLoaded;
        _load = Task.WhenAll(ViewModel.YouTube.LoadAsync(), ViewModel.Talkshow.LoadAsync());
        await _load;
    }

    private void OnTabChanged(object sender, SelectionChangedEventArgs e)
    {
        if (e.OriginalSource != Tabs) return;
        RunButton.Content = Tabs.SelectedIndex == 0 ? "Dựng video YouTube" : "Dựng talkshow";
        BatchButton.Visibility = Tabs.SelectedIndex == 0 ? Visibility.Collapsed : Visibility.Visible;
    }

    private void OnRun(object sender, RoutedEventArgs e)
    {
        if (Tabs.SelectedIndex == 0) ViewModel.YouTube.StartCommand.Execute(null);
        else ViewModel.Talkshow.StartCommand.Execute(null);
    }

    private void OnBatch(object sender, RoutedEventArgs e) => ViewModel.Talkshow.StartBatchCommand.Execute(null);

    private async void OnSlidesDrop(object sender, DragEventArgs e)
    {
        if (e.Data.GetData(DataFormats.FileDrop) is string[] paths) await ViewModel.YouTube.AddSlides(paths);
    }
}
