using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using SuperMOOO.App.Shell;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S09;

[Screen("S09", "Tải & quét video", ScreenRegistry.Workflow, 13)]
public partial class DownloadView : UserControl, IAsyncScreen
{
    private Task _load = Task.CompletedTask;

    public DownloadView(DownloadViewModel viewModel, ScreenJobsViewModel jobs)
    {
        InitializeComponent();
        ScreenJobs.Attach(jobs, JobOwner.Screen("S09"));
        jobs.JobSucceeded += _ => viewModel.RefreshCommand.Execute(null);
        DataContext = viewModel;
        Loaded += OnLoaded;
    }

    public Task WhenLoadedAsync() => _load;

    private DownloadViewModel Vm => (DownloadViewModel)DataContext;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        Loaded -= OnLoaded;
        _load = Vm.LoadAsync();
        await _load;
    }

    // Enter lấy danh sách, Shift+Enter xuống dòng để nhập nhiều liên kết; dán nhiều dòng không đi qua phím Enter nên vẫn hoạt động.
    private void OnUrlsKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key != Key.Enter || Keyboard.Modifiers.HasFlag(ModifierKeys.Shift)) return;
        e.Handled = true;
        if (Vm.FetchCommand.CanExecute(null)) Vm.FetchCommand.Execute(null);
    }

    private void OnResultsKeyDown(object sender, KeyEventArgs e)
    {
        // Checkbox trong ô tự xử lý Space.
        if (e.OriginalSource is CheckBox) return;
        switch (e.Key)
        {
            case Key.Space:
                Vm.ToggleRows(ResultsGrid.SelectedItems.OfType<ResultRow>());
                e.Handled = true;
                break;
            case Key.Enter when ResultsGrid.SelectedItem is ResultRow row:
                Vm.OpenLinkCommand.Execute(row);
                e.Handled = true;
                break;
        }
    }

    private void OnHistoryKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key != Key.Delete || e.OriginalSource is TextBox) return;
        e.Handled = true;
        Vm.DeleteSelectedCommand.Execute(null);
    }
}
