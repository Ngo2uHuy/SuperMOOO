using SuperMOOO.Core.Operations;
using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S11;

[Screen("S11", "Theo dõi & lắng nghe MXH", ScreenRegistry.Workflow, 15)]
public partial class MonitorView : UserControl, IAsyncScreen
{
    private Task _load = Task.CompletedTask;

    private readonly ChannelLessonsViewModel _lessons;

    public MonitorView(MonitorViewModel viewModel, OperationRunnerPanel listening, ScreenJobsViewModel jobs, ChannelLessonsViewModel lessons)
    {
        InitializeComponent();
        ScreenJobs.Attach(jobs, JobOwner.Screen("S11"), JobTypes.WatchCheck);
        DataContext = viewModel;
        listening.Initialize(OperationGroup.Monitor, "social_listening.get_youtube_channel_details_endpoint");
        // Các thao tác này đã có thẻ riêng ở S11; handler vẫn giữ để chỗ khác gọi.
        string[] hidden = ["crawl.add_watchlist", "crawl.list_watchlist", "crawl.delete_watchlist", "crawl.check_watchlist_item_now", "social_listening.get_compliance_audit_logs_endpoint"];
        foreach (var item in listening.ViewModel.Operations.Where(o => hidden.Contains(o.Key)).ToList()) listening.ViewModel.Operations.Remove(item);
        listening.ShowRunButton = true;
        listening.Grid.ViewModel.JobsOwner = JobOwner.Screen("S11");
        listening.Margin = new Thickness(0, 12, 0, 0);
        Tabs.Items.Add(new TabItem { Header = "Social listening", Content = listening });
        _lessons = lessons;
        Tabs.Items.Add(new TabItem { Header = "Bài học từ kênh", Content = new ChannelLessonsPanel(lessons) });
        viewModel.ChartChanged += (_, _) => Chart.SetSamples(viewModel.ChartSamples);
        Loaded += OnLoaded;
    }

    public Task WhenLoadedAsync() => _load;

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        _load = Task.WhenAll(((MonitorViewModel)DataContext).LoadAsync(), _lessons.LoadAsync());
        await _load;
    }
}
