using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Shell;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S17;

[Screen("S17", "Dựng video (Timeline)", ScreenRegistry.Editing, 9)]
public partial class TimelineView : UserControl
{
    private readonly TimelineViewModel _vm;
    public TimelineView(TimelineViewModel vm, MediaPreviewPane preview, ScreenJobsViewModel jobs, IServiceProvider services)
    {
        InitializeComponent(); _vm = vm; DataContext = vm;
        ScreenJobs.Attach(jobs, JobOwner.Screen("S17"));
        preview.AllowExpand = true;
        preview.EmptyText = "Thêm video để xem ngay. Bấm Xem bản dựng để kiểm tra các chỉnh sửa.";
        PreviewHost.Content = preview;
        vm.PreviewReady += (_, path) => { preview.Open(path, true); preview.Seek(vm.Playhead); };
        vm.PreviewInvalidated += (_, _) => preview.Clear();
        vm.PreviewStale += (_, _) => preview.Pause();
        vm.SeekRequested += (_, _) => { if (vm.IsPreviewCurrent) preview.Seek(vm.Playhead); };
        preview.TimeChanged += (_, seconds) => { if (vm.IsPreviewCurrent) vm.Playhead = Math.Clamp(seconds, 0, vm.Duration); };
        Drop += async (_, e) =>
        {
            if (e.Data.GetData(DataFormats.FileDrop) is string[] files) { e.Handled = true; await vm.AddPathsAsync(files); }
        };
        PreviewKeyDown += (_, e) =>
        {
            if (e.OriginalSource is TextBox or ComboBox or Slider or System.Windows.Controls.Primitives.ToggleButton or PasswordBox || !vm.CanEdit) return;
            if (Keyboard.Modifiers == ModifierKeys.Control && e.Key == Key.Z) { vm.UndoCommand.Execute(null); e.Handled = true; }
            else if (Keyboard.Modifiers == ModifierKeys.Control && e.Key == Key.Y) { vm.RedoCommand.Execute(null); e.Handled = true; }
            else if (e.Key == Key.Delete) { vm.DeleteCommand.Execute(null); e.Handled = true; }
            else if (e.Key == Key.S && Keyboard.Modifiers == ModifierKeys.None) { vm.SplitCommand.Execute(null); e.Handled = true; }
            // Space trên nút đang focus phải bấm nút đó, không phát/dừng.
            else if (e.Key == Key.Space && Keyboard.Modifiers == ModifierKeys.None && e.OriginalSource is not System.Windows.Controls.Primitives.ButtonBase) { preview.TogglePlay(); e.Handled = true; }
        };
        Unloaded += (_, _) => preview.Pause();
        MotionButton.Click += async (_, _) =>
        {
            var dialog = (MotionGraphicsDialog)services.GetService(typeof(MotionGraphicsDialog))!;
            dialog.Owner = Window.GetWindow(this);
            preview.Pause();
            if (dialog.ShowDialog() == true && dialog.Result is { } request) await vm.InsertMotionAsync(request);
        };
    }
    private void FitClick(object sender, RoutedEventArgs e) => _vm.Zoom = Math.Clamp((TimelineScroll.ViewportWidth - 190) / Math.Max(1, _vm.Project.Clips.Select(c => c.End).DefaultIfEmpty(0).Max()), 0.1, 150);
    private void TimelineScrolled(object sender, ScrollChangedEventArgs e) => TimelineCanvas.InvalidateVisual();
}
