using System.Windows.Controls;
using System.Windows.Threading;

namespace SuperMOOO.App.Features.S11;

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
        Unloaded += (_, _) => { _timer.Stop(); _viewModel.Stop(); };
    }

    private void OnTimerTick(object? sender, EventArgs e)
    {
        if (_viewModel.AutoRefresh && _viewModel.CanFetch) _viewModel.RefreshCommand.Execute(null);
    }
}
