using System.Windows.Controls;
using System.Windows.Threading;

namespace SuperMOOO.App.Features.S26;

[Service(ServiceLifetime.Transient)]
public partial class MusicChartsView : UserControl
{
    private readonly MusicChartsViewModel _viewModel;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMinutes(30) };

    public MusicChartsView(MusicChartsViewModel viewModel)
    {
        InitializeComponent();
        DataContext = _viewModel = viewModel;
        _timer.Tick += OnTimerTick;
        Loaded += (_, _) => _timer.Start();
        Unloaded += (_, _) => _timer.Stop();
    }

    /// <summary>Gọi khi cả màn S26 bị gỡ; chuyển tab con cũng phát Unloaded nên không huỷ ở đây.</summary>
    public void Stop() => _viewModel.Stop();

    private void OnTimerTick(object? sender, EventArgs e)
    {
        if (_viewModel.AutoRefresh && _viewModel.CanFetch) _viewModel.RefreshCommand.Execute(null);
    }
}
