using System.Windows;
using System.Windows.Controls;
using LibVLCSharp.Shared;
using LibVLCSharp.WPF;
using SuperMOOO.App.Shell;
using Wpf.Ui.Controls;
using Button = Wpf.Ui.Controls.Button;
using TextBlock = System.Windows.Controls.TextBlock;

namespace SuperMOOO.App.Controls;

/// <summary>Xem trước video/âm thanh bằng LibVLC với thanh điều khiển bo góc: phát/tạm dừng, tua, âm lượng, mốc thời gian.</summary>
[Service(ServiceLifetime.Transient)]
public sealed class MediaPreviewPane : UserControl, IDisposable
{
    // Nhớ mức âm lượng trong phiên để mọi khung xem (kể cả cửa sổ phóng to) dùng chung.
    private static double s_volume = 80;

    private readonly LibVlcHost _host;
    private readonly VideoView _view = new();
    private readonly Grid _stage = new();
    private readonly EmptyState _empty = new() { Icon = SymbolRegular.Video24, Text = "Chưa có video để xem trước. Kết quả sẽ hiện ở đây khi chạy xong." };
    private readonly Button _toggle = new() { Icon = new SymbolIcon(SymbolRegular.Play24), ToolTip = "Phát", IsEnabled = false };
    // IsMoveToPointEnabled: bấm vào thanh thì nhảy thẳng tới điểm đó (mặc định WPF chỉ nhích từng bước).
    private readonly Slider _seek = new() { Minimum = 0, Maximum = 1, IsMoveToPointEnabled = true, Margin = new Thickness(12, 0, 12, 0), VerticalAlignment = VerticalAlignment.Center, IsEnabled = false, ToolTip = "Vị trí phát" };
    private readonly Slider _volume = new() { Minimum = 0, Maximum = 100, Value = 80, IsMoveToPointEnabled = true, Width = 96, VerticalAlignment = VerticalAlignment.Center, ToolTip = "Âm lượng" };
    private readonly TextBlock _time = new() { Text = "00:00 / 00:00", MinWidth = 96, VerticalAlignment = VerticalAlignment.Center, TextAlignment = TextAlignment.Right };
    private readonly Button _expand = new() { Icon = new SymbolIcon(SymbolRegular.FullScreenMaximize24), ToolTip = "Phóng to (Esc để đóng)", IsEnabled = false };
    private readonly Grid _holder = new();
    private readonly Border _frame;
    private double _aspect;
    private MediaPlayer? _player;
    private bool _updatingSeek;
    private Action<MediaPreviewPane, bool>? _reopen;
    private long _startAt;
    private long _resumeAt;
    private float _resumePosition;
    private Task _releasing = Task.CompletedTask;

    public MediaPreviewPane(LibVlcHost host)
    {
        _host = host;
        _toggle.SetResourceReference(StyleProperty, "IconButton");
        _toggle.Margin = new Thickness(0);
        _expand.SetResourceReference(StyleProperty, "IconButton");
        _expand.Margin = new Thickness(8, 0, 0, 0);
        _time.SetResourceReference(TextBlock.ForegroundProperty, "TextFillColorSecondaryBrush");

        var speaker = new SymbolIcon(SymbolRegular.Speaker224) { Margin = new Thickness(12, 0, 6, 0), VerticalAlignment = VerticalAlignment.Center };
        var bar = new DockPanel { LastChildFill = true };
        DockPanel.SetDock(_toggle, Dock.Left);
        DockPanel.SetDock(_expand, Dock.Right);
        DockPanel.SetDock(_volume, Dock.Right);
        DockPanel.SetDock(speaker, Dock.Right);
        DockPanel.SetDock(_time, Dock.Right);
        bar.Children.Add(_toggle);
        bar.Children.Add(_expand);
        bar.Children.Add(_volume);
        bar.Children.Add(speaker);
        bar.Children.Add(_time);
        System.Windows.Automation.AutomationProperties.SetName(_seek, "Vị trí phát");
        bar.Children.Add(_seek);

        var transport = Rounded(bar, "CardBackgroundFillColorDefaultBrush");
        transport.Padding = new Thickness(8, 6, 12, 6);
        transport.Margin = new Thickness(0, 8, 0, 0);
        DockPanel.SetDock(transport, Dock.Bottom);

        _stage.Children.Add(_empty);
        _frame = Rounded(_stage, "SolidBackgroundFillColorTertiaryBrush");
        _frame.ClipToBounds = true;
        _holder.Children.Add(_frame);
        _holder.SizeChanged += (_, _) => FitFrame();
        Content = new DockPanel { Children = { transport, _holder } };

        _toggle.Click += (_, _) => TogglePlay();
        _expand.Click += (_, _) => Expand();
        _seek.ValueChanged += (_, e) =>
        {
            if (_updatingSeek || _player is null) return;
            if (HasEnded) Reopen((long)(e.NewValue * _player.Length), false, (float)e.NewValue);
            else if (_player.IsSeekable) _player.Position = (float)e.NewValue;
        };
        _volume.Value = s_volume;
        _volume.ValueChanged += (_, e) =>
        {
            s_volume = e.NewValue;
            if (_player is not null) _player.Volume = (int)e.NewValue;
        };
        Focusable = true;
        MouseDown += (_, _) => Focus();
        PreviewKeyDown += OnKeyDown;
        Unloaded += (_, _) => Release();
        Loaded += (_, _) => Restore();
    }

    /// <summary>View được giữ cache nên Unloaded chỉ là chuyển màn: dừng và nhả media (giữ MediaPlayer để dùng lại), nhớ mốc đang xem.</summary>
    private void Release()
    {
        if (_player is not { Media: not null } player) return;
        _resumeAt = Math.Max(0, player.Time);
        _resumePosition = Math.Max(0, player.Position);
        // Stop() chờ LibVLC dừng luồng phát, có thể chặn UI lâu; Restore chờ xong rồi mới nạp lại.
        _releasing = Task.Run(() =>
        {
            player.Stop();
            player.Media = null;
        });
    }

    private void OnKeyDown(object sender, System.Windows.Input.KeyEventArgs e)
    {
        if (_player?.Media is null || e.OriginalSource is System.Windows.Controls.Primitives.ButtonBase or Slider) return;
        switch (e.Key)
        {
            case System.Windows.Input.Key.Space:
                TogglePlay();
                break;
            case System.Windows.Input.Key.Left or System.Windows.Input.Key.Right:
                Seek(Math.Max(0, _player.Time + (e.Key == System.Windows.Input.Key.Left ? -5000 : 5000)) / 1000d);
                break;
            default:
                return;
        }

        e.Handled = true;
    }

    /// <summary>Quay lại màn: nạp lại media đã nhả (chưa phát), mốc cũ áp khi bấm phát hoặc khi được tua.</summary>
    private void Restore()
    {
        if (!_releasing.IsCompleted)
        {
            _releasing.ContinueWith(_ => Restore(), TaskScheduler.FromCurrentSynchronizationContext());
            return;
        }

        if (_reopen is null || _player?.Media is not null) return;
        var at = _resumeAt;
        _reopen(this, false);
        _startAt = at;
        _updatingSeek = true;
        _seek.Value = _resumePosition;
        _updatingSeek = false;
    }

    /// <summary>Hiện nút phóng to; tắt ở chính cửa sổ phóng to.</summary>
    public bool AllowExpand
    {
        get => _expand.Visibility == Visibility.Visible;
        set => _expand.Visibility = value ? Visibility.Visible : Visibility.Collapsed;
    }

    public event EventHandler<double>? TimeChanged;
    public void Seek(double seconds)
    {
        if (!double.IsFinite(seconds) || _player is null) return;
        var ms = (long)(Math.Max(0, seconds) * 1000);
        if (HasEnded) Reopen(ms, false, _player.Length > 0 ? (float)Math.Min(1, (double)ms / _player.Length) : 0);
        else if (_player.IsSeekable) _player.Time = ms;
        else _startAt = ms;
    }
    public void Pause()
    {
        if (_player?.IsPlaying == true) _player.Pause();
    }
    public void Clear()
    {
        Dispose();
        _stage.Children.Remove(_view);
        if (!_stage.Children.Contains(_empty)) _stage.Children.Add(_empty);
        _reopen = null; _startAt = 0;
        _seek.Value = 0;
        _toggle.IsEnabled = _seek.IsEnabled = _expand.IsEnabled = false;
        _time.Text = "00:00 / 00:00";
        _aspect = 0;
        FitFrame();
    }

    /// <summary>Khung xem co giãn theo tỉ lệ video (dọc/ngang), lớn nhất vừa vùng hiển thị; chưa biết kích thước thì phủ kín.</summary>
    private void FitFrame()
    {
        if (_aspect <= 0 || _holder.ActualWidth <= 0 || _holder.ActualHeight <= 0)
        {
            _frame.Width = _frame.Height = double.NaN;
            return;
        }
        var width = Math.Min(_holder.ActualWidth, _holder.ActualHeight * _aspect);
        _frame.Width = width;
        _frame.Height = width / _aspect;
    }

    private void ReadVideoSize()
    {
        uint width = 0, height = 0;
        if (_player?.Size(0, ref width, ref height) != true || width == 0 || height == 0) return;
        _aspect = (double)width / height;
        FitFrame();
    }

    /// <summary>Câu hướng dẫn khi chưa có media.</summary>
    public string EmptyText
    {
        get => _empty.Text ?? "";
        set => _empty.Text = value;
    }

    /// <summary>Nạp file cục bộ hoặc URL; mặc định chưa phát để người dùng chủ động.</summary>
    public void Open(string pathOrUrl, bool autoPlay = false)
    {
        EnsurePlayer();
        var type = Uri.TryCreate(pathOrUrl, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https" ? FromType.FromLocation : FromType.FromPath;
        using var media = new LibVLCSharp.Shared.Media(_host.Instance, pathOrUrl, type);
        _reopen = (pane, play) => pane.Open(pathOrUrl, play);
        Load(media, autoPlay);
    }

    /// <summary>Phát luồng mạng: tiếng tách riêng (YouTube) gắn làm slave để LibVLC đồng bộ với hình; header gửi qua tuỳ chọn http của LibVLC.</summary>
    public void OpenStream(string videoUrl, string? audioUrl, IReadOnlyDictionary<string, string> headers, bool autoPlay = false)
    {
        EnsurePlayer();
        using var media = new LibVLCSharp.Shared.Media(_host.Instance, videoUrl, FromType.FromLocation);
        if (headers.TryGetValue("User-Agent", out var agent)) media.AddOption(":http-user-agent=" + agent);
        if (headers.TryGetValue("Referer", out var referrer)) media.AddOption(":http-referrer=" + referrer);
        if (audioUrl is not null) media.AddSlave(MediaSlaveType.Audio, 4, audioUrl);
        _reopen = (pane, play) => pane.OpenStream(videoUrl, audioUrl, headers, play);
        Load(media, autoPlay);
    }

    public void Dispose()
    {
        var player = Interlocked.Exchange(ref _player, null);
        if (player is null) return;
        _view.MediaPlayer = null;
        // Stop/Dispose chờ LibVLC dừng luồng phát nên không chạy trên UI thread.
        _ = Task.Run(() =>
        {
            player.Stop();
            player.Dispose();
        });
    }

    private static Border Rounded(UIElement child, string background)
    {
        var border = new Border { Child = child, BorderThickness = new Thickness(1) };
        border.SetResourceReference(Border.CornerRadiusProperty, "Radius");
        border.SetResourceReference(Border.BackgroundProperty, background);
        border.SetResourceReference(Border.BorderBrushProperty, "CardStrokeColorDefaultBrush");
        return border;
    }

    private void Load(LibVLCSharp.Shared.Media media, bool autoPlay)
    {
        // LibVLC không vẽ hình khi chưa phát: không tự phát thì mở ở trạng thái dừng tại khung đầu để khung xem luôn có hình.
        if (!autoPlay) media.AddOption(":start-paused");
        _player!.Media = media;
        _seek.Value = 0;
        _toggle.IsEnabled = _seek.IsEnabled = _expand.IsEnabled = true;
        _player.Play();
    }

    public void TogglePlay()
    {
        if (_player?.Media is null) return;
        if (HasEnded) Reopen(0, true, 0);
        else if (_player.IsPlaying) _player.Pause();
        else _player.Play();
    }

    // Phát hết video LibVLC ở trạng thái Ended: Play() và tua đều bị bỏ qua (media lại có start-paused), nên nạp lại media rồi tua tới mốc.
    private bool HasEnded => _player?.State is VLCState.Ended or VLCState.Error;

    private void Reopen(long at, bool play, float position)
    {
        if (_reopen is null) return;
        _reopen(this, play);
        _startAt = at;
        _updatingSeek = true;
        _seek.Value = position;
        _updatingSeek = false;
    }

    /// <summary>
    /// Mở cùng media trong cửa sổ lớn (phóng to toàn màn hình) và phát tiếp từ mốc đang xem; đóng thì quay lại khung nhỏ ở mốc mới.
    /// Dùng player riêng vì VideoView của LibVLC gắn với cửa sổ chủ, không chuyển sang cửa sổ khác được.
    /// </summary>
    private void Expand()
    {
        if (_reopen is null || _player is null) return;
        var resume = _player.Time;
        _player.Pause();

        var pane = new MediaPreviewPane(_host) { AllowExpand = false, Margin = new Thickness(16, 0, 16, 16) };
        var window = new FluentWindow
        {
            Title = "Xem video", Owner = Window.GetWindow(this), WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Width = 1280, Height = 800, WindowState = WindowState.Maximized, ShowInTaskbar = false,
            ExtendsContentIntoTitleBar = true, WindowBackdropType = ThemeService.Backdrop
        };
        var titleBar = new TitleBar { Title = window.Title, ShowMinimize = false };
        Grid.SetRow(pane, 1);
        window.Content = new Grid { RowDefinitions = { new RowDefinition { Height = GridLength.Auto }, new RowDefinition() }, Children = { titleBar, pane } };
        DialogKeys.CloseOnEscape(window);
        window.Loaded += (_, _) =>
        {
            _reopen(pane, true);
            pane._startAt = resume;
        };
        window.Closed += (_, _) =>
        {
            var at = pane._player is { Time: > 0 } p ? p.Time : pane._resumeAt;
            pane.Dispose();
            if (_player is { IsSeekable: true } && at > 0) _player.Time = at;
        };
        window.ShowDialog();
    }

    private void ShowPlaying(bool playing)
    {
        _toggle.Icon = new SymbolIcon(playing ? SymbolRegular.Pause24 : SymbolRegular.Play24);
        _toggle.ToolTip = playing ? "Tạm dừng" : "Phát";
    }

    private void EnsurePlayer()
    {
        if (_player is not null) return;
        // VideoView dựng cửa sổ phủ khi Loaded nên chỉ đưa vào cây giao diện khi thật sự có media để phát.
        _stage.Children.Remove(_empty);
        if (!_stage.Children.Contains(_view)) _stage.Children.Add(_view);
        _player =new MediaPlayer(_host.Instance) { Volume = (int)_volume.Value };
        _view.MediaPlayer = _player;
        _player.Playing += (_, _) => Dispatcher.BeginInvoke(() =>
        {
            ShowPlaying(true);
            // Không gọi MediaPlayer trong callback của LibVLC (dễ treo) nên tua tới mốc tiếp nối ở UI thread.
            if (_startAt > 0 && _player is not null) _player.Time = _startAt;
            _startAt = 0;
        });
        _player.Paused += (_, _) => Dispatcher.BeginInvoke(() =>
        {
            ShowPlaying(false);
            // Mở ở trạng thái dừng (start-paused) có thể không qua Playing: tua tới mốc tiếp nối ở đây để hiện đúng khung.
            if (_startAt > 0 && _player is { IsSeekable: true }) _player.Time = _startAt;
            _startAt = 0;
        });
        _player.Stopped += (_, _) => Dispatcher.BeginInvoke(() => ShowPlaying(false));
        _player.EndReached += (_, _) => Dispatcher.BeginInvoke(() => ShowPlaying(false));
        _player.PositionChanged += (_, e) => Dispatcher.BeginInvoke(() => ShowPosition(e.Position));
        _player.Vout += (_, _) => Dispatcher.BeginInvoke(ReadVideoSize);
    }

    private void ShowPosition(float position)
    {
        if (_player is null) return;
        _updatingSeek = true;
        _seek.Value = position;
        _updatingSeek = false;
        _time.Text = $"{Format(_player.Time)} / {Format(_player.Length)}";
        TimeChanged?.Invoke(this, Math.Max(0, _player.Time) / 1000d);
    }

    private static string Format(long ms) => TimeSpan.FromMilliseconds(Math.Max(0, ms)).ToString(ms >= 3_600_000 ? @"h\:mm\:ss" : @"mm\:ss");
}
