using System.Windows.Controls;

namespace SuperMOOO.App.Features.S11;

[Service(ServiceLifetime.Transient)]
public partial class KeywordAnalysisView : UserControl
{
    public KeywordAnalysisView(KeywordAnalysisViewModel viewModel)
    {
        InitializeComponent();
        DataContext = viewModel;
        Unloaded += (_, _) => { viewModel.FetchCommand.Cancel(); viewModel.RefreshCommand.Cancel(); };
    }
}
