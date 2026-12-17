using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S25;

[Screen("S25", "Nhạc AI & Playlist", ScreenRegistry.Creative, 5)]
public partial class MusicStudioView : UserControl, IAsyncScreen
{
    private readonly MusicStudioViewModel _vm;
    private Task _load = Task.CompletedTask;

    public MusicStudioView(MusicStudioViewModel vm, MediaPreviewPane preview, ScreenJobsViewModel jobs)
    {
        InitializeComponent();
        _vm = vm; DataContext = vm;
        ScreenJobs.Attach(jobs, JobOwner.Screen("S25"));
        PreviewHost.Content = preview;
        preview.EmptyText = "Chọn bài và bấm Nghe bài chọn, hoặc Phát kết quả sau khi dựng.";
        vm.PreviewRequested += path => preview.Open(path, true);
        jobs.ResultSelected += (_, path) => preview.Open(path);
        vm.SunoFormChanged += BuildSunoForm;
        Loaded += OnLoaded;
    }

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        Loaded -= OnLoaded;
        _load = _vm.LoadAsync(); await _load;
    }

    private static readonly string[] AudioExts = [".wav", ".mp3", ".flac", ".m4a", ".ogg", ".opus", ".aac", ".mp4", ".webm"];
    private static readonly string[] ImageExts = [".png", ".jpg", ".jpeg", ".webp", ".bmp"];

    private void FileDragOver(object sender, DragEventArgs e)
    {
        e.Effects = e.Data.GetDataPresent(DataFormats.FileDrop) ? DragDropEffects.Copy : DragDropEffects.None;
        e.Handled = true;
    }

    private static string? FirstWith(DragEventArgs e, string[] exts) =>
        FileDrop.Paths(e)?.FirstOrDefault(p => exts.Contains(System.IO.Path.GetExtension(p), StringComparer.OrdinalIgnoreCase));

    private void ReferenceDrop(object sender, DragEventArgs e)
    {
        e.Handled = true;
        _vm.SetReference(FirstWith(e, AudioExts));
    }

    private async void ImageDrop(object sender, DragEventArgs e)
    {
        e.Handled = true;
        await _vm.SetImageAsync(FirstWith(e, ImageExts));
    }

    private void TrackTitleChanged(object sender, RoutedEventArgs e) => TrackList.Items.Refresh();

    private void BuildSunoForm()
    {
        SunoFields.Children.Clear(); _vm.ReadSunoArguments = null;
        if (_vm.SunoTool is not { } tool) return;
        try
        {
            var form = new SunoSchemaForm(tool.InputSchema);
            SunoFields.Children.Add(form);
            _vm.ReadSunoArguments = form.Read;
        }
        catch (NotSupportedException e)
        {
            SunoFields.Children.Add(new TextBlock { Text = e.Message, TextWrapping = TextWrapping.Wrap });
        }
    }
}
