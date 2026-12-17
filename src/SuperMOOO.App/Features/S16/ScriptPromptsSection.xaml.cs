using System.Windows.Controls;

namespace SuperMOOO.App.Features.S16;

[SettingsSection("scriptprompts", "Mẫu prompt kịch bản", 13)]
public partial class ScriptPromptsSection : UserControl
{
    public ScriptPromptsSection(ScriptPromptsViewModel viewModel)
    {
        InitializeComponent();
        DataContext = viewModel;
    }
}
