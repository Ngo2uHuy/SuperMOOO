using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Shell;

namespace SuperMOOO.App.Features.S26;

[Screen("S26", "Phân tích viral", ScreenRegistry.Workflow, 15)]
public partial class ViralAnalysisView : UserControl, IAsyncScreen
{
    private Task _load = Task.CompletedTask;

    public ViralAnalysisView(ViralAnalysisViewModel viewModel, TrendsView trends, KeywordAnalysisView keywords, MusicChartsView musicCharts)
    {
        InitializeComponent();
        DataContext = viewModel;
        Tabs.Items.Insert(1, new TabItem { Header = "Xu hướng", Content = trends });
        Tabs.Items.Insert(2, new TabItem { Header = "Phân tích từ khoá", Content = keywords });
        Tabs.Items.Insert(3, new TabItem { Header = "Bảng xếp hạng nhạc", Content = musicCharts });
        Loaded += OnLoaded;
        Unloaded += (_, _) => { keywords.Stop(); musicCharts.Stop(); };
    }

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        _load = ((ViralAnalysisViewModel)DataContext).LoadAsync();
        await _load;
    }
}
