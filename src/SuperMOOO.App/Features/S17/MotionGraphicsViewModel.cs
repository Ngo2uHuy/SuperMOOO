using System.Collections.ObjectModel;
using System.Globalization;
using System.IO;
using System.Text.Json;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Media.MotionGraphics;
using SuperMOOO.Workflows.Timeline;

namespace SuperMOOO.App.Features.S17;

public sealed partial class MotionTemplateItem(MotionTemplate template) : ObservableObject
{
    public MotionTemplate Template => template;
    public string Title => template.Title;
    public string Info => $"{template.CategoryLabel} · {template.Duration:0.#} giây" + (template.Transparent ? " · trong suốt" : "");
    [ObservableProperty] public partial ImageSource? Thumbnail { get; set; }
}

/// <summary>Một ô nhập sinh từ biến của mẫu; Value luôn là chuỗi, renderer đổi kiểu theo Field.Type.</summary>
public sealed partial class MotionFieldViewModel(MotionField meta, IDialogService dialogs) : ObservableObject
{
    public MotionField Field => meta;
    public string Label => meta.Label;
    public string Hint => meta.Type switch
    {
        "number" when meta.Min is not null || meta.Max is not null => $"Số, từ {meta.Min?.ToString("0.##") ?? "…"} đến {meta.Max?.ToString("0.##") ?? "…"}",
        "color" => "Màu dạng #RRGGBB",
        "font" => "Tên phông (vd. Inter, Arial)",
        "image" => "Ảnh trên máy; để trống = ảnh mẫu",
        _ => meta.Key.StartsWith("text:", StringComparison.Ordinal) ? "Mặc định: " + meta.Default : "",
    };
    public bool IsText => meta.Type is "font" or "number" || (meta.Type == "string" && !IsMultiline);
    public bool IsMultiline => meta.Type == "string" && (meta.Default.Contains('\n') || meta.Default.Length > 60);
    public bool IsColor => meta.Type == "color";
    public bool IsBoolean => meta.Type == "boolean";
    public bool IsEnum => meta.Type == "enum";
    public bool IsImage => meta.Type == "image";
    public IReadOnlyList<MotionOption> Options => meta.Options;
    [ObservableProperty] public partial string Value { get; set; } = meta.Type == "image" ? "" : meta.Default;

    public bool Flag
    {
        get => Value.Equals("true", StringComparison.OrdinalIgnoreCase);
        set => Value = value ? "true" : "false";
    }

    public Brush? Swatch
    {
        get
        {
            try { return new BrushConverter().ConvertFromString(Value.Trim()) as Brush; }
            catch (FormatException) { return null; }
            catch (NotSupportedException) { return null; }
        }
    }

    partial void OnValueChanged(string value) { OnPropertyChanged(nameof(Flag)); OnPropertyChanged(nameof(Swatch)); }

    [RelayCommand]
    private void Browse()
    {
        if (dialogs.OpenFile("Chọn ảnh", "Ảnh|*.png;*.jpg;*.jpeg;*.webp;*.gif;*.svg|Tất cả|*.*") is { } path) Value = path;
    }
}

/// <summary>Thư viện mẫu HyperFrames: lọc, điền biến, xem trước (job Interactive), trả yêu cầu render cho timeline chèn.</summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class MotionGraphicsViewModel(MotionGraphicsRenderer renderer, MotionGraphicsService service, JobTracker tracker, IDialogService dialogs)
    : ObservableObject
{
    private const string AllCategories = "Tất cả";
    private readonly List<MotionTemplateItem> _all = [];
    private CancellationTokenSource? _cts;

    public ObservableCollection<MotionTemplateItem> Items { get; } = [];
    public ObservableCollection<MotionFieldViewModel> Fields { get; } = [];
    public ObservableCollection<string> Categories { get; } = [AllCategories];
    [ObservableProperty] public partial string Search { get; set; } = "";
    [ObservableProperty] public partial string Category { get; set; } = AllCategories;
    [ObservableProperty] public partial MotionTemplateItem? Selected { get; set; }
    [ObservableProperty] public partial string Duration { get; set; } = "";
    [ObservableProperty] public partial bool Transparent { get; set; }
    [ObservableProperty] public partial string? Status { get; set; }
    [ObservableProperty] public partial double Progress { get; set; }
    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(PreviewCommand), nameof(InsertCommand), nameof(CancelCommand))]
    public partial bool IsRunning { get; set; }
    public bool HasSelection => Selected is not null;
    public string Details => Selected?.Template is { } t
        ? $"{t.CategoryLabel} · mặc định {t.Duration:0.##} giây · {t.Width}×{t.Height}" + (t.Transparent ? " · nền trong suốt" : "")
        : "Chọn một mẫu bên trái.";
    public string Description => Selected?.Template.Description ?? "";
    public string TransparentHint => Selected?.Template.Transparent == false
        ? "Mẫu này có nền riêng: bỏ chọn để chèn như clip video thường (nối vào cuối)."
        : "Chèn làm lớp phủ tại vạch đỏ, nhìn thấy video bên dưới. Bỏ chọn để chèn như clip video thường (nối vào cuối).";

    /// <summary>Yêu cầu render khi người dùng bấm "Chèn vào timeline"; null nếu đóng.</summary>
    public MotionRenderRequest? Result { get; private set; }
    public event EventHandler<string>? PreviewReady;
    public event EventHandler? CloseRequested;

    public async Task LoadAsync()
    {
        if (_all.Count > 0) return;
        try
        {
            foreach (var t in (await renderer.CatalogAsync()).OrderBy(t => t.Title, StringComparer.CurrentCultureIgnoreCase))
                _all.Add(new MotionTemplateItem(t));
        }
        catch (Exception ex) when (JobViewModelBase.IsExpected(ex) || ex is JsonException)
        {
            dialogs.Error(ex.Message);
            return;
        }
        foreach (var label in _all.Select(i => i.Template.CategoryLabel).Distinct().Order(StringComparer.CurrentCultureIgnoreCase)) Categories.Add(label);
        Filter();
        Selected = Items.FirstOrDefault();
        // Giải mã ảnh nhỏ ngoài luồng UI; ảnh lỗi để trống ô.
        foreach (var item in _all)
            if (item.Template.Thumbnail is { } path)
                item.Thumbnail = await Task.Run(() => LoadThumbnail(path));
    }

    private static ImageSource? LoadThumbnail(string path)
    {
        try
        {
            var image = new BitmapImage();
            image.BeginInit();
            image.CacheOption = BitmapCacheOption.OnLoad;
            image.DecodePixelWidth = 192;
            image.UriSource = new Uri(path);
            image.EndInit();
            image.Freeze();
            return image;
        }
        catch (Exception ex) when (ex is IOException or NotSupportedException or UnauthorizedAccessException) { return null; }
    }

    partial void OnSearchChanged(string value) => Filter();
    partial void OnCategoryChanged(string value) => Filter();

    private void Filter()
    {
        var words = Search.Trim().Split(' ', StringSplitOptions.RemoveEmptyEntries);
        Items.Clear();
        foreach (var item in _all)
        {
            var t = item.Template;
            if (Category != AllCategories && t.CategoryLabel != Category) continue;
            var haystack = $"{t.Title} {t.Id} {t.Description} {t.CategoryLabel}";
            if (words.All(w => haystack.Contains(w, StringComparison.CurrentCultureIgnoreCase))) Items.Add(item);
        }
    }

    partial void OnSelectedChanged(MotionTemplateItem? value)
    {
        Fields.Clear();
        if (value is not null)
        {
            foreach (var field in value.Template.Fields) Fields.Add(new MotionFieldViewModel(field, dialogs));
            Duration = value.Template.Duration.ToString("0.##", CultureInfo.InvariantCulture);
            Transparent = value.Template.Transparent;
        }
        foreach (var name in new[] { nameof(HasSelection), nameof(Details), nameof(Description), nameof(TransparentHint) }) OnPropertyChanged(name);
        PreviewCommand.NotifyCanExecuteChanged();
        InsertCommand.NotifyCanExecuteChanged();
    }

    private bool CanRun => Selected is not null && !IsRunning;

    private MotionRenderRequest Build(bool preview)
    {
        if (!double.TryParse(Duration.Replace(',', '.'), NumberStyles.Float, CultureInfo.InvariantCulture, out var seconds) || seconds is < 0.5 or > MotionGraphicsRenderer.MaxDuration)
            throw new ArgumentException($"Thời lượng phải từ 0,5 đến {MotionGraphicsRenderer.MaxDuration:0} giây.");
        foreach (var f in Fields.Where(f => f.Field.Type == "number" && f.Value.Trim().Length > 0))
            if (!double.TryParse(f.Value.Replace(',', '.'), NumberStyles.Float, CultureInfo.InvariantCulture, out _))
                throw new ArgumentException($"\"{f.Label}\" phải là số.");
        return new MotionRenderRequest(Selected!.Template.Id, Fields.ToDictionary(f => f.Field.Key, f => f.Value), seconds, Transparent, preview);
    }

    [RelayCommand(CanExecute = nameof(CanRun))]
    private async Task PreviewAsync()
    {
        MotionRenderRequest request;
        try { request = Build(true); }
        catch (ArgumentException ex) { dialogs.Error(ex.Message); return; }
        IsRunning = true;
        Progress = 0;
        Status = "Đang dựng bản xem trước…";
        _cts = new CancellationTokenSource();
        string? id = null;
        try
        {
            using (JobOwner.Begin(JobOwner.Screen("S17"))) id = await service.EnqueueAsync(request, _cts.Token);
            var done = await tracker.WaitAsync(id, s =>
            {
                if (s.Progress >= 0) Progress = Math.Round(s.Progress * 100);
                if (!string.IsNullOrEmpty(s.Message)) Status = s.Message;
            }, _cts.Token);
            if (done.Status == JobStatus.Succeeded && done.Result?["path"]?.GetValue<string>() is { } path)
            {
                Status = "Bản xem trước (nửa độ phân giải, 15 khung/giây).";
                PreviewReady?.Invoke(this, path);
            }
            else if (done.Status == JobStatus.Cancelled) Status = "Đã huỷ.";
            else { Status = "Lỗi: " + done.Error; dialogs.Error(done.Error ?? "Không dựng được bản xem trước."); }
        }
        catch (OperationCanceledException)
        {
            if (id is not null) await tracker.CancelAsync(id);
            Status = "Đã huỷ.";
        }
        catch (Exception ex) when (JobViewModelBase.IsExpected(ex)) { Status = "Lỗi: " + ErrorText.Clean(ex.Message); dialogs.Error(ex.Message); }
        finally
        {
            IsRunning = false;
            _cts?.Dispose();
            _cts = null;
        }
    }

    [RelayCommand(CanExecute = nameof(IsRunning))]
    private void Cancel() => _cts?.Cancel();

    [RelayCommand(CanExecute = nameof(CanRun))]
    private void Insert()
    {
        try { Result = Build(false); }
        catch (ArgumentException ex) { dialogs.Error(ex.Message); return; }
        CloseRequested?.Invoke(this, EventArgs.Empty);
    }
}
