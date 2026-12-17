using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;

namespace SuperMOOO.App.Features.S21;

[Screen("S21", "Kho thành phẩm", ScreenRegistry.Release, 18)]
public partial class ContentLibraryView : UserControl, IAsyncScreen
{
    private Task _load = Task.CompletedTask;

    public ContentLibraryView(ContentLibraryViewModel viewModel)
    {
        InitializeComponent();
        DataContext = viewModel;
        Loaded += OnLoaded;
        AllowDrop = true;
        DragOver += (_, e) =>
        {
            e.Effects = e.Data.GetDataPresent(DataFormats.FileDrop) ? DragDropEffects.Copy : DragDropEffects.None;
            e.Handled = true;
        };
        Drop += async (_, e) =>
        {
            if (FileDrop.Paths(e) is not { } paths) return;
            e.Handled = true;
            await viewModel.DropAsync(paths);
        };
    }

    private ContentLibraryViewModel ViewModel => (ContentLibraryViewModel)DataContext;

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        _load = ViewModel.LoadAsync();
        await _load;
    }
}
