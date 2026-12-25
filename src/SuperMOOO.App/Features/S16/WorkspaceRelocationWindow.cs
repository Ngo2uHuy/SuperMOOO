using System.Diagnostics;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Threading;
using SuperMOOO.Infrastructure.Operations;

namespace SuperMOOO.App.Features.S16;

/// <summary>
/// Cửa sổ tiến trình tối giản lúc khởi động (chưa có host, theme): chép model nhiều GB sang ổ khác mất vài phút, không để app trông như treo.
/// </summary>
internal static class WorkspaceRelocationWindow
{
    public static WorkspaceRelocationResult? Run()
    {
        if (WorkspaceLocation.ReadPlan() is not { } plan) return null;

        var text = new TextBlock { Text = "Đang chuẩn bị…", TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 12) };
        var bar = new ProgressBar { Height = 14, IsIndeterminate = true, Maximum = 1 };
        var finished = false;
        var window = new Window
        {
            Title = "SuperMOOO: đang chuyển dữ liệu sang " + plan.Root,
            Width = 620, SizeToContent = SizeToContent.Height, ResizeMode = ResizeMode.NoResize,
            WindowStartupLocation = WindowStartupLocation.CenterScreen,
            Content = new StackPanel
            {
                Margin = new Thickness(20),
                Children =
                {
                    new TextBlock { Text = "Đừng tắt máy. Lỗi giữa chừng thì dữ liệu cũ giữ nguyên và app dùng tiếp vị trí cũ.", TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 12) },
                    text, bar
                }
            }
        };
        window.Closing += (_, e) => e.Cancel = !finished;
        window.Show();

        var dispatcher = window.Dispatcher;
        var clock = Stopwatch.StartNew();
        var progress = new Reporter(update =>
        {
            // Báo theo từng file: chỉ cập nhật giao diện ~10 lần/giây.
            if (clock.ElapsedMilliseconds < 100) return;
            clock.Restart();
            dispatcher.BeginInvoke(() =>
            {
                text.Text = update.Text;
                bar.IsIndeterminate = update.Fraction < 0;
                if (update.Fraction >= 0) bar.Value = update.Fraction;
            });
        });
        var task = Task.Run(() => WorkspaceRelocation.TryApplyPending(progress));
        var frame = new DispatcherFrame();
        task.ContinueWith(_ => dispatcher.BeginInvoke(() => frame.Continue = false), TaskScheduler.Default);
        Dispatcher.PushFrame(frame);
        finished = true;
        window.Close();
        return task.GetAwaiter().GetResult();
    }

    private sealed class Reporter(Action<(double Fraction, string Text)> report) : IProgress<(double Fraction, string Text)>
    {
        private readonly Lock _gate = new();

        public void Report((double Fraction, string Text) value)
        {
            lock (_gate) report(value);
        }
    }
}
