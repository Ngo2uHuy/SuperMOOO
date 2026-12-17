using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Threading;
using SuperMOOO.App.Shell;

namespace SuperMOOO.App.Features.S07;

[Screen("S07", "Tự động A→Z", ScreenRegistry.Workflow, 11)]
public partial class AutoWorkflowView : UserControl, IAsyncScreen
{
    private readonly DispatcherTimer _refresh = new() { Interval = TimeSpan.FromSeconds(5) };
    private Task _load = Task.CompletedTask;

    public AutoWorkflowView(AutoWorkflowViewModel viewModel)
    {
        InitializeComponent();
        DataContext = viewModel;
        Drop += (_, e) =>
        {
            if (e.Data.GetData(DataFormats.FileDrop) is string[] paths) viewModel.AddSources(paths);
        };
        _refresh.Tick += async (_, _) =>
        {
            try { await viewModel.TickAsync(); }
            catch (Exception ex) when (ex is InvalidOperationException or IOException) { /* lượt sau thử lại */ }
        };
        Loaded += OnLoaded;
        Unloaded += (_, _) => _refresh.Stop();
    }

    // TextBox tự xử lý kéo-thả chữ nên phải chặn ở Preview để nhận file (nối từng dòng, không dùng FileDrop.Multiple).
    private void OnSourceDragOver(object sender, DragEventArgs e)
    {
        e.Effects = e.Data.GetDataPresent(DataFormats.FileDrop) ? DragDropEffects.Copy : DragDropEffects.None;
        e.Handled = true;
    }

    private void OnSourceDrop(object sender, DragEventArgs e)
    {
        if (e.Data.GetData(DataFormats.FileDrop) is not string[] paths) return;
        ((AutoWorkflowViewModel)DataContext).AddSources(paths);
        e.Handled = true;
    }

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        _refresh.Start();
        if (_load != Task.CompletedTask) return;
        _load = ((AutoWorkflowViewModel)DataContext).LoadAsync();
        await _load;
    }
}
