using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S27;

[Screen("S27", "Video karaoke", ScreenRegistry.Creative, 6)]
public partial class KaraokeView : UserControl, IAsyncScreen
{
    private readonly KaraokeViewModel _vm;
    private Task _load = Task.CompletedTask;

    public KaraokeView(KaraokeViewModel vm, MediaPreviewPane preview, ScreenJobsViewModel jobs)
    {
        InitializeComponent();
        _vm = vm; DataContext = vm;
        ScreenJobs.Attach(jobs, JobOwner.Screen("S27"));
        preview.EmptyText = "Video karaoke phát được ở đây khi dựng xong (hoặc chọn tác vụ đã xong ở khung Tác vụ).";
        ClipHost.Content = preview;
        vm.ResultReady += (_, path) => preview.Open(path);
        vm.PlayRequested += (_, line) =>
        {
            preview.Open(line.Path, autoPlay: true);
            preview.Seek(line.Start);
        };
        jobs.ResultSelected += (_, path) => vm.ShowResult(path);
        Loaded += OnLoaded;
    }

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        Loaded -= OnLoaded;
        _load = _vm.LoadAsync(); await _load;
    }
}
