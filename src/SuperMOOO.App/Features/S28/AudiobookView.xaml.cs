using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S28;

[Screen("S28", "Sách nói", ScreenRegistry.Creative, 7)]
public partial class AudiobookView : UserControl, IAsyncScreen
{
    private readonly AudiobookViewModel _vm;
    private Task _load = Task.CompletedTask;

    public AudiobookView(AudiobookViewModel vm, MediaPreviewPane preview, ScreenJobsViewModel jobs)
    {
        InitializeComponent();
        _vm = vm; DataContext = vm;
        ScreenJobs.Attach(jobs, JobOwner.Screen("S28"));
        PreviewHost.Content = preview;
        preview.EmptyText = "Chọn chương và bấm Nghe chương, hoặc Phát kết quả sau khi dựng.";
        vm.PreviewRequested += path => preview.Open(path, true);
        jobs.ResultSelected += (_, path) => preview.Open(path);
        Loaded += OnLoaded;
    }

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        Loaded -= OnLoaded;
        _load = _vm.LoadAsync(); await _load;
    }

    private void FileDragOver(object sender, DragEventArgs e)
    {
        e.Effects = e.Data.GetDataPresent(DataFormats.FileDrop) ? DragDropEffects.Copy : DragDropEffects.None;
        e.Handled = true;
    }

    private async void ChapterDrop(object sender, DragEventArgs e)
    {
        e.Handled = true;
        await _vm.AddFilesAsync(FileDrop.Paths(e));
    }

    private void ChapterTitleChanged(object sender, RoutedEventArgs e) => ChapterList.Items.Refresh();
}
