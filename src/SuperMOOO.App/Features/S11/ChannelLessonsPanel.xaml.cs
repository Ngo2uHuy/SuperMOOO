using System.Windows.Controls;

namespace SuperMOOO.App.Features.S11;

public partial class ChannelLessonsPanel : UserControl
{
    public ChannelLessonsPanel(ChannelLessonsViewModel viewModel)
    {
        InitializeComponent();
        DataContext = viewModel;
    }

    public ChannelLessonsViewModel ViewModel => (ChannelLessonsViewModel)DataContext;
}
