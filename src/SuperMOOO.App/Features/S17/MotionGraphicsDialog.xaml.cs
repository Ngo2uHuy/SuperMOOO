using System.Windows;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Media.MotionGraphics;
using Wpf.Ui.Controls;

namespace SuperMOOO.App.Features.S17;

[Service(ServiceLifetime.Transient)]
public partial class MotionGraphicsDialog : FluentWindow
{
    private readonly MotionGraphicsViewModel _vm;

    public MotionGraphicsDialog(MotionGraphicsViewModel viewModel, MediaPreviewPane preview)
    {
        InitializeComponent();
        WindowBackdropType = ThemeService.Backdrop;
        DialogKeys.CloseOnEscape(this);
        DataContext = _vm = viewModel;
        preview.EmptyText = "Bấm Xem trước để dựng nhanh mẫu với nội dung đã điền.";
        PreviewHost.Content = preview;
        viewModel.PreviewReady += (_, path) => preview.Open(path, true);
        viewModel.CloseRequested += (_, _) => { DialogResult = true; };
        Loaded += async (_, _) => await viewModel.LoadAsync();
        Closing += (_, _) => { if (_vm.CancelCommand.CanExecute(null)) _vm.CancelCommand.Execute(null); };
        Closed += (_, _) => preview.Dispose();
    }

    public MotionRenderRequest? Result => _vm.Result;

    private void CloseClick(object sender, RoutedEventArgs e) => Close();
}

