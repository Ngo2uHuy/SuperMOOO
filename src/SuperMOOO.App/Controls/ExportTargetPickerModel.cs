using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Windows.Data;
using SuperMOOO.Media.Ffmpeg;

namespace SuperMOOO.App.Controls;

public sealed record ExportChoice(string Id, string Label);

/// <summary>Khối lưu riêng lựa chọn "Xuất cho" cho màn chưa có khối lưu UI của mình.</summary>
public sealed class ExportUiSettings
{
    public ExportSettings? Export { get; set; }
}

/// <summary>
/// Bộ chọn "Xuất cho" dùng chung cho mọi màn xuất video: preset nền tảng + chất lượng + khớp khung.
/// Màn giữ một instance, nạp bằng <see cref="Load"/> và lưu lại khi <see cref="Changed"/>.
/// </summary>
public sealed partial class ExportTargetPickerModel : ObservableObject
{
    private bool _loading;
    private readonly List<ExportTarget> _targets;

    /// <param name="filter">Chỉ hiện preset màn dựng được (vd. S18 chỉ 16:9/9:16); "Giữ nguyên nguồn" luôn có.</param>
    /// <param name="allowCustom">Thêm mục "Tuỳ chỉnh" cho màn có ô tỉ lệ/độ phân giải riêng sửa tay được (S06).</param>
    public ExportTargetPickerModel(Func<ExportTarget, bool>? filter = null, bool allowCustom = false)
    {
        _targets = [.. ExportTargets.All.Where(t => !t.IsPreset || filter is null || filter(t)), .. allowCustom ? [ExportTargets.Custom] : Array.Empty<ExportTarget>()];
        TargetView = new ListCollectionView(_targets);
        TargetView.GroupDescriptions.Add(new PropertyGroupDescription(nameof(ExportTarget.Group)));
        RefreshQualities();
        Refresh();
    }

    public ICollectionView TargetView { get; }
    public ObservableCollection<ExportChoice> Qualities { get; } = [];
    public IReadOnlyList<ExportChoice> Fits { get; } = [.. ExportFits.All.Select(f => new ExportChoice(f, ExportTargets.FitLabel(f)))];

    [ObservableProperty] public partial ExportTarget Target { get; set; } = ExportTargets.Original;
    [ObservableProperty] public partial string Quality { get; set; } = ExportQualities.Standard;
    [ObservableProperty] public partial string Fit { get; set; } = ExportFits.Blur;
    /// <summary>Thời lượng video (giây) nếu màn biết trước, để cảnh báo giới hạn nền tảng.</summary>
    [ObservableProperty] public partial double? DurationSeconds { get; set; }
    [ObservableProperty] public partial string Summary { get; set; } = "";
    [ObservableProperty] public partial string Warning { get; set; } = "";

    public bool IsPlatform => Target.IsPreset;
    /// <summary>Không theo preset ("Giữ nguyên nguồn" hoặc "Tuỳ chỉnh"): màn hiện lại ô tỉ lệ/độ phân giải của riêng nó.</summary>
    public bool IsOriginal => !Target.IsPreset;

    /// <summary>null khi không theo preset: màn encode như trước.</summary>
    public ExportSettings? Export => Target.IsPreset ? new ExportSettings(Target.Id, Quality, Fit) : null;

    public ExportSettings Settings => new(Target.Id, Quality, Fit);

    public event EventHandler? Changed;

    public void Load(ExportSettings? settings)
    {
        settings ??= new ExportSettings();
        _loading = true;
        try
        {
            var target = ExportTargets.Find(settings.Target);
            Target = _targets.Contains(target) ? target : ExportTargets.Original;
            Quality = Qualities.Any(q => q.Id == settings.Quality) ? settings.Quality : ExportQualities.Standard;
            Fit = ExportFits.All.Contains(settings.Fit) ? settings.Fit : ExportFits.Blur;
        }
        finally { _loading = false; }
        Refresh();
    }

    /// <summary>Picker nạp từ khoá cài đặt riêng và tự lưu mỗi lần đổi (màn chưa có khối lưu UI).</summary>
    public static ExportTargetPickerModel Bound(ISettingsStore settings, string key)
    {
        var model = new ExportTargetPickerModel();
        model.Bind(settings, key);
        return model;
    }

    /// <summary>Nạp từ khoá cài đặt riêng và tự lưu mỗi lần đổi.</summary>
    private void Bind(ISettingsStore settings, string key)
    {
        Load(settings.Get<ExportUiSettings>(key).Export);
        Changed += (_, _) => _ = settings.SetAsync(key, new ExportUiSettings { Export = Settings });
    }

    partial void OnTargetChanged(ExportTarget value)
    {
        value ??= ExportTargets.Original;
        RefreshQualities();
        OnPropertyChanged(nameof(IsPlatform));
        OnPropertyChanged(nameof(IsOriginal));
        Notify();
    }

    partial void OnQualityChanged(string value) => Notify();
    partial void OnFitChanged(string value) => Notify();
    partial void OnDurationSecondsChanged(double? value) => Refresh();

    private void RefreshQualities()
    {
        var keep = Quality;
        var list = ExportTargets.QualitiesFor(Target ?? ExportTargets.Original);
        Qualities.Clear();
        foreach (var q in list) Qualities.Add(new ExportChoice(q, ExportTargets.QualityLabel(q)));
        // 4K không có ở preset dọc/mạng xã hội: lùi về Cao thay vì để trống.
        Quality = list.Contains(keep) ? keep : keep == ExportQualities.UltraHd ? ExportQualities.High : ExportQualities.Standard;
    }

    private void Notify()
    {
        if (_loading) return;
        Refresh();
        Changed?.Invoke(this, EventArgs.Empty);
    }

    private void Refresh()
    {
        if (Export is not { } export || ExportPlan.Resolve(export, (0, 0), 30) is not { } plan)
        {
            Summary = Target.IsCustom ? "Theo các ô tỉ lệ, độ phân giải, FPS, bitrate bên dưới." : "Giữ kích thước, fps và chất lượng như màn đang làm.";
            Warning = "";
            return;
        }

        Summary = $"{plan.Summary} · H.264 · nguồn ≤ 60 fps giữ nguyên fps";
        var notes = new List<string>(plan.Warnings);
        if (plan.Quality == ExportQualities.UltraHd) notes.Add("Nguồn dưới 4K thì phóng to không nét hơn, chỉ nặng file; nên chọn Cao.");
        notes.AddRange(ExportTargets.LimitWarnings(plan.Target, DurationSeconds, null));
        if (notes.Count == 0 && ExportTargets.LimitNote(plan.Target) is { Length: > 0 } limit) notes.Add(limit);
        Warning = string.Join(" ", notes);
    }
}
