using System.Windows.Controls;

namespace SuperMOOO.App.Features.S26;

[Service(ServiceLifetime.Transient)]
public partial class KeywordAnalysisView : UserControl
{
    private readonly KeywordAnalysisViewModel _viewModel;

    public KeywordAnalysisView(KeywordAnalysisViewModel viewModel)
    {
        InitializeComponent();
        DataContext = _viewModel = viewModel;
    }

    /// <summary>Gọi khi cả màn S26 bị gỡ; chuyển tab con cũng phát Unloaded nên không huỷ ở đây.</summary>
    public void Stop() { _viewModel.FetchCommand.Cancel(); _viewModel.RefreshCommand.Cancel(); }
}
