using System.ComponentModel;
using System.Globalization;
using System.Windows;
using System.Windows.Automation.Peers;
using System.Windows.Automation.Provider;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Media;
using SuperMOOO.App.Controls;
using Wpf.Ui;
using Wpf.Ui.Controls;

namespace SuperMOOO.App.Shell;

public partial class MainWindow : FluentWindow
{
    private readonly Dictionary<string, NavigationViewItem> _items = [];
    private readonly ScreenRegistry _screens;
    private readonly ScreenVisibility _visibility;
    private readonly List<NavigationViewItemHeader> _headers = [];
    private bool? _wide;

    public MainWindow(MainViewModel viewModel, CommandPalette palette, ScreenRegistry screens, ThemeService theme,
        ISnackbarService snackbar, IContentDialogService contentDialogs, ScreenVisibility visibility)
    {
        InitializeComponent();
        DataContext = viewModel;
        _screens = screens;
        _visibility = visibility;
        WindowBackdropType = ThemeService.Backdrop;
        snackbar.SetSnackbarPresenter(Snackbar);
        contentDialogs.SetDialogHost(DialogHost);
        theme.Attach(this);
        BuildNavigation(screens);

        CommandBindings.Add(new CommandBinding(ApplicationCommands.Help, (_, _) => viewModel.ShowHelpCommand.Execute(null)));
        // Khung tác vụ của từng màn dùng GoToPage + mã màn (vd. "S15") để mở màn khác.
        CommandBindings.Add(new CommandBinding(NavigationCommands.GoToPage, (_, e) => { if (e.Parameter is string id) Open(id); }));
        InputBindings.Add(new KeyBinding(new RelayCommand(FocusSearch), Key.K, ModifierKeys.Control));
        // Preview để Ctrl+Enter vẫn chạy khi con trỏ đang ở ô nhập nhiều dòng (TextBox nuốt Enter ở KeyDown).
        PreviewKeyDown += OnShortcut;

        Search.TextChanged += (box, e) =>
        {
            e.Handled = true;   // tự lọc theo màn + tác vụ thay cho bộ lọc chuỗi mặc định
            if (e.Reason == AutoSuggestionBoxTextChangeReason.UserInput) box.ItemsSource = palette.Search(e.Text);
        };
        // Danh sách còn mở nghĩa là đang di chuyển bằng phím; chỉ mở màn khi đã chốt (click/Enter).
        Search.SuggestionChosen += (box, e) =>
        {
            if (!box.IsSuggestionListOpen && e.SelectedItem is PaletteItem item) Open(item.ScreenId);
        };
        Search.QuerySubmitted += (_, e) =>
        {
            if (palette.Search(e.QueryText).FirstOrDefault() is { } item) Open(item.ScreenId);
        };

        viewModel.PropertyChanged += OnViewModelChanged;
        visibility.Changed += (_, _) => RebuildNavigation();
        SizeChanged += (_, e) => AdaptPane(e.NewSize.Width);
        // Thanh thu gọn chỉ còn icon: ẩn tiêu đề nhóm để không bị cắt chữ.
        Nav.PaneOpened += (_, _) => ShowHeaders(true);
        Nav.PaneClosed += (_, _) => ShowHeaders(false);
        Loaded += (_, _) => ShowCurrent();
    }

    public MainViewModel ViewModel => (MainViewModel)DataContext;

    private void BuildNavigation(ScreenRegistry screens)
    {
        Nav.MenuItems.Clear();
        Nav.FooterMenuItems.Clear();
        _items.Clear();
        _headers.Clear();
        string[] footer = ["S15", "S16"];
        var frequent = ViewModel.FrequentScreens;
        var groups = new List<(string Title, IEnumerable<ScreenDescriptor> Screens)>();
        if (frequent.Count > 0) groups.Add(("HAY DÙNG", frequent));
        groups.AddRange(screens.All.Where(s => !footer.Contains(s.Id) && !frequent.Any(f => f.Id == s.Id) && _visibility.IsVisible(s.Id))
            .GroupBy(s => s.Category).Select(g => (g.Key, (IEnumerable<ScreenDescriptor>)g)));
        foreach (var group in groups)
        {
            // Nhãn nhóm chữ hoa nhỏ, màu nhạt để tách hẳn khỏi mục bấm được.
            var header = new NavigationViewItemHeader
            {
                Text = group.Title.ToUpper(CultureInfo.CurrentCulture), Margin = new Thickness(8, 16, 0, 4), FontSize = 11, FontWeight = FontWeights.SemiBold
            };
            header.SetResourceReference(ForegroundProperty, "TextFillColorTertiaryBrush");
            System.Windows.Automation.AutomationProperties.SetName(header, SentenceCase(group.Title));
            _headers.Add(header);
            Nav.MenuItems.Add(header);
            foreach (var screen in group.Screens) Nav.MenuItems.Add(Item(screen));
        }

        foreach (var screen in screens.All.Where(s => footer.Contains(s.Id) && _visibility.IsVisible(s.Id))) Nav.FooterMenuItems.Add(Item(screen));
        ShowHeaders(Nav.IsPaneOpen);
    }

    private static string SentenceCase(string text) => text[..1] + text[1..].ToLower(CultureInfo.CurrentCulture);

    private NavigationViewItem Item(ScreenDescriptor screen)
    {
        var item = new NavigationViewItem
        {
            Content = screen.Title,
            Icon = new SymbolIcon(screen.Icon),
            ToolTip = $"{screen.Id} · {screen.Description}"
        };
        item.Click += (_, _) => ViewModel.Select(screen);
        _items[screen.Id] = item;
        return item;
    }

    private void Open(string screenId)
    {
        var parts = screenId.Split(':', 2);
        if (_screens.Find(parts[0]) is { } screen)
        {
            ViewModel.Select(screen);
            if (parts.Length == 2 && ViewModel.CurrentView is ISectionScreen sections) sections.OpenSection(parts[1]);
        }
        Search.Text = "";
    }

    private void FocusSearch()
    {
        Nav.IsPaneOpen = true;
        // Ô tìm chỉ hiện sau khi thanh điều hướng mở xong layout.
        Dispatcher.BeginInvoke(() => Search.Focus(), System.Windows.Threading.DispatcherPriority.Input);
    }

    /// <summary>Cửa sổ hẹp thì thu gọn thanh điều hướng để vùng làm việc giữ được bố cục 2 cột; chỉ đổi khi vượt ngưỡng nên không đè thao tác bật/tắt tay.</summary>
    private void AdaptPane(double width)
    {
        var wide = width >= 1200;
        if (wide == _wide) return;
        _wide = wide;
        Nav.IsPaneOpen = wide;
        ShowHeaders(wide);
    }

    private void ShowHeaders(bool visible)
    {
        foreach (var header in _headers) header.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
    }

    private void OnViewModelChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName == nameof(MainViewModel.FrequentScreens)) RebuildNavigation();
        if (e.PropertyName == nameof(MainViewModel.CurrentView) && IsLoaded) ShowCurrent();
    }

    private void RebuildNavigation() =>
        Dispatcher.BeginInvoke(() =>
        {
            BuildNavigation(_screens);
            foreach (var (id, item) in _items)
                if (id == ViewModel.Selected?.Id) item.Activate(Nav);
        }, System.Windows.Threading.DispatcherPriority.Background);

    /// <summary>
    /// Mọi màn đã mở nằm sẵn trong một Grid, chuyển màn chỉ đổi Visibility: gỡ/gắn lại cả cây control vào Frame làm áp lại template và
    /// đo lại layout (~140 ms mỗi lần chuyển, đo bằng --smoke), ẩn/hiện chỉ ~15 ms. Màn bị ẩn vẫn nhận Unloaded và hiện lại nhận Loaded
    /// (phát tay cho cả cây) để code dừng timer/video, nạp lại dữ liệu theo Loaded/Unloaded chạy như khi còn gỡ khỏi cây.
    /// </summary>
    private readonly System.Windows.Controls.Grid _host = new();
    private FrameworkElement? _shown;
    private bool _hostAttached;

    private void ShowCurrent()
    {
        if (ViewModel.CurrentView is not FrameworkElement view) return;
        // Frame của NavigationView chặn kế thừa thuộc tính, nên đặt màu chữ theo theme cho từng màn.
        view.SetResourceReference(TextElement.ForegroundProperty, "TextFillColorPrimaryBrush");
        if (!_hostAttached) { Nav.ReplaceContent(_host); _hostAttached = true; }
        if (!ReferenceEquals(_shown, view))
        {
            var fresh = !_host.Children.Contains(view);
            if (_shown is { } previous)
            {
                previous.Visibility = Visibility.Collapsed;
                RaiseTree(previous, UnloadedEvent);
            }

            view.Visibility = Visibility.Visible;
            if (fresh) _host.Children.Add(view);
            else RaiseTree(view, LoadedEvent);
            _shown = view;
        }

        foreach (var (id, item) in _items)
        {
            if (id == ViewModel.Selected?.Id) item.Activate(Nav);
            else item.Deactivate(Nav);
        }
    }

    /// <summary>Ctrl+Enter chạy nút chính đầu tiên đang bật của màn hiện tại; Esc huỷ tác vụ đang chạy của màn (nếu có).</summary>
    private void OnShortcut(object sender, KeyEventArgs e)
    {
        if (_shown is null || !IsActive) return;
        var isRun = e.Key == Key.Enter && Keyboard.Modifiers == ModifierKeys.Control;
        var isCancel = e.Key == Key.Escape && Keyboard.Modifiers == ModifierKeys.None;
        if (!isRun && !isCancel) return;
        if (Keyboard.FocusedElement is DependencyObject focus && InOverlay(focus)) return;

        if (isRun)
        {
            if (VisualDescendants(_shown).OfType<Wpf.Ui.Controls.Button>().FirstOrDefault(b =>
                    b.Appearance == ControlAppearance.Primary && b.IsEnabled && b.IsVisible && b.ActualWidth > 0) is not { } button) return;
            if (new ButtonAutomationPeer(button).GetPattern(PatternInterface.Invoke) is IInvokeProvider invoke) invoke.Invoke();
        }
        else
        {
            var cancel = VisualDescendants(_shown).OfType<FrameworkElement>().Select(f => f.DataContext).Distinct()
                .Where(vm => vm is not null and not Features.S15.JobsViewModel and not ScreenJobsViewModel)
                .Select(vm => vm!.GetType().GetProperty("CancelCommand")?.GetValue(vm) as ICommand)
                .FirstOrDefault(c => c is not null && c.CanExecute(null));
            if (cancel is null) return;
            cancel.Execute(null);
        }

        e.Handled = true;
    }

    /// <summary>Popup/danh sách đổ xuống/hộp thoại/ô tìm đang mở dùng Esc, Enter của riêng nó nên phím tắt toàn cục không chen vào.</summary>
    private bool InOverlay(DependencyObject element)
    {
        for (var node = element; node is not null; node = (node as Visual is not null ? VisualTreeHelper.GetParent(node) : null) ?? LogicalTreeHelper.GetParent(node))
            if ((node is ComboBox { IsDropDownOpen: true } or Popup or System.Windows.Controls.ContextMenu) || ReferenceEquals(node, DialogHost) || ReferenceEquals(node, Search))
                return true;
        return false;
    }

    private static IEnumerable<DependencyObject> VisualDescendants(DependencyObject root)
    {
        var stack = new Stack<DependencyObject>([root]);
        while (stack.Count > 0)
        {
            var node = stack.Pop();
            yield return node;
            for (var i = VisualTreeHelper.GetChildrenCount(node) - 1; i >= 0; i--) stack.Push(VisualTreeHelper.GetChild(node, i));
        }
    }

    private static void RaiseTree(DependencyObject root, RoutedEvent routed)
    {
        var seen = new HashSet<DependencyObject>();
        var stack = new Stack<DependencyObject>([root]);
        while (stack.Count > 0)
        {
            var node = stack.Pop();
            if (!seen.Add(node)) continue;
            if (node is FrameworkElement element) element.RaiseEvent(new RoutedEventArgs(routed, element));
            if (node is Visual or System.Windows.Media.Media3D.Visual3D)
                for (var i = VisualTreeHelper.GetChildrenCount(node) - 1; i >= 0; i--) stack.Push(VisualTreeHelper.GetChild(node, i));
            // Con logic không thuộc visual tree (nội dung TabItem chưa chọn) chưa từng Loaded nên không phát giả; chỉ giữ phần tử không phải Visual (Run, Hyperlink…).
            foreach (var child in LogicalTreeHelper.GetChildren(node).OfType<DependencyObject>().Where(c => c is not Visual and not System.Windows.Media.Media3D.Visual3D)) stack.Push(child);
        }
    }
}
