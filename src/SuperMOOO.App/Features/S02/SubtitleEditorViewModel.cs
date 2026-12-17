using System.Collections.ObjectModel;
using System.Globalization;
using System.IO;
using System.Text;
using SuperMOOO.AI.Catalog;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Features.S01;
using SuperMOOO.Workflows;
using SuperMOOO.Workflows.Localize;
using SuperMOOO.Workflows.Subtitles;
using SuperMOOO.Core.Jobs;

namespace SuperMOOO.App.Features.S02;

public sealed record SubtitleRow(int Number, SubtitleEntry Entry)
{
    public string Start => SubtitleEditing.FormatTime(Entry.Start);
    public string End => SubtitleEditing.FormatTime(Entry.End);
    public string Duration => $"{Math.Max(0, Entry.End - Entry.Start):0.00}s";
    public string Text => Entry.Text;
    public string Translation => Entry.Translation;
}

/// <summary>
/// Danh sách + trình sửa từng câu dùng chung cho S02 và S06 (R15). Dịch/ASR/áp dụng vào dự án chỉ có ở S02.
/// </summary>
[Service(ServiceLifetime.Transient)]
public sealed partial class SubtitleEditorViewModel(SubtitleEditingService editing, LocalizeService localize, IAudioPlayer player,
    JobTracker tracker, IDialogService dialogs) : JobViewModelBase(tracker, dialogs), IExitGuard
{
    /// <summary>Màn đang nhúng trình sửa (S06 dùng lại) để job bóc phụ đề hiện ở khung tác vụ của đúng màn đó.</summary>
    public string JobsScreen { get; set; } = "S02";

    protected override string JobsOwner => JobOwner.Screen(JobsScreen);

    private IReadOnlyList<SubtitleEntry> _entries = [];

    public ObservableCollection<SubtitleRow> Rows { get; } = [];
    public IReadOnlyList<LanguageChoice> Languages { get; } = [.. LanguageCatalog.All.Select(l => new LanguageChoice(l.Code, $"{l.Name} ({l.Code})"))];

    /// <summary>S06 chỉ sửa một lớp chữ, nên ẩn cột/ô bản dịch.</summary>
    [ObservableProperty] public partial bool ShowTranslation { get; set; } = true;
    [ObservableProperty] public partial string SourceVideo { get; set; } = "";
    [ObservableProperty] public partial LanguageChoice? TargetLanguage { get; set; }
    [ObservableProperty] public partial SubtitleRow? SelectedRow { get; set; }
    [ObservableProperty] public partial string EditStart { get; set; } = "";
    [ObservableProperty] public partial string EditEnd { get; set; } = "";
    [ObservableProperty] public partial string EditText { get; set; } = "";
    [ObservableProperty] public partial string EditTranslation { get; set; } = "";
    [ObservableProperty] public partial string CountText { get; set; } = "Tổng số câu: 0";

    /// <summary>Có video nguồn xem được: S02 bật khung xem trước và các nút lấy mốc từ vị trí phát; S06 không đặt SourceVideo nên giữ như cũ.</summary>
    [ObservableProperty] public partial bool HasPreview { get; set; }

    partial void OnSourceVideoChanged(string value) => HasPreview = File.Exists(value);

    /// <summary>View chuyển yêu cầu tua sang khung xem trước (VM không giữ player).</summary>
    public event EventHandler<double>? SeekRequested;

    /// <summary>Vị trí đang phát (giây), do view cập nhật từ khung xem trước.</summary>
    public double Playhead { get; set; }

    /// <summary>Vị trí con trỏ trong ô lời gốc, do view cập nhật; dùng để tách câu.</summary>
    public int EditTextCaret { get; set; } = -1;

    private bool _quietSeek;

    public IReadOnlyList<SubtitleEntry> Entries => _entries;

    public void Initialize() => TargetLanguage ??= Languages[0];

    private bool _dirty;

    public string? ExitWarning => _entries.Count > 0 && (_dirty || SelectedRow is { } row && HasPendingEdit(row))
        ? "Biên tập phụ đề (S02) có chỉnh sửa chưa xuất SRT hoặc chưa áp dụng vào dự án. Chọn Huỷ để quay lại lưu."
        : null;

    public void Load(IReadOnlyList<SubtitleEntry> entries)
    {
        _dirty = false;
        _entries = entries;
        Refresh(-1);
    }

    partial void OnSelectedRowChanged(SubtitleRow? oldValue, SubtitleRow? newValue)
    {
        // Đổi dòng mà ô sửa chưa lưu thì lưu cho dòng cũ, tránh mất chỉnh sửa. Dòng cũ đã bị thay/xoá/nạp lại (Entry không còn trong danh sách) thì bỏ qua.
        if (oldValue is not null && oldValue.Number - 1 is var at && at < _entries.Count && ReferenceEquals(_entries[at], oldValue.Entry) && HasPendingEdit(oldValue))
            Save(at);
        if (newValue is null) return;
        EditStart = newValue.Start;
        EditEnd = newValue.End;
        EditText = newValue.Entry.Text;
        EditTranslation = newValue.Entry.Translation;
        EditTextCaret = -1;
        if (HasPreview && !_quietSeek) SeekRequested?.Invoke(this, newValue.Entry.Start);
    }

    private void Refresh(int select)
    {
        Rows.Clear();
        for (var i = 0; i < _entries.Count; i++) Rows.Add(new SubtitleRow(i + 1, _entries[i]));
        CountText = $"Tổng số câu: {_entries.Count}";
        SelectedRow = select >= 0 && select < Rows.Count ? Rows[select] : null;
    }

    /// <summary>Thêm/xoá một câu chỉ chèn/gỡ đúng dòng đó rồi đánh số lại phần sau, không dựng lại cả danh sách.</summary>
    private void InsertRow(int index)
    {
        Rows.Insert(index, new SubtitleRow(index + 1, _entries[index]));
        Renumber(index + 1);
        CountText = $"Tổng số câu: {_entries.Count}";
        SelectedRow = Rows[index];
    }

    private void Renumber(int from)
    {
        for (var i = from; i < Rows.Count; i++) Rows[i] = new SubtitleRow(i + 1, _entries[i]);
    }

    /// <summary>Chỉ thay đúng dòng vừa lưu để không dựng lại cả danh sách (mất cuộn/lựa chọn).</summary>
    private void RefreshRow(int index)
    {
        Rows[index] = new SubtitleRow(index + 1, _entries[index]);
        // Lưu lại câu đang chọn không được kéo video về đầu câu khi người dùng đang xem.
        _quietSeek = true;
        SelectedRow = Rows[index];
        _quietSeek = false;
    }

    private bool HasPendingEdit(SubtitleRow row) =>
        EditStart != row.Start || EditEnd != row.End || EditText.Trim() != row.Entry.Text || EditTranslation.Trim() != row.Entry.Translation;

    private int SelectedIndex => SelectedRow is null ? -1 : SelectedRow.Number - 1;

    /// <summary>Các câu đang chọn trong danh sách (Ctrl/Shift), do view cập nhật; thao tác một câu vẫn dùng <see cref="SelectedRow"/>.</summary>
    public IReadOnlyList<SubtitleRow> SelectedRows { get; set; } = [];

    /// <summary>Chỉ số các câu đang chọn, tăng dần; bỏ dòng cũ đã bị thay/xoá khỏi danh sách.</summary>
    private List<int> SelectedIndices => [.. SelectedRows
        .Where(r => r.Number - 1 is var i && i >= 0 && i < _entries.Count && ReferenceEquals(_entries[i], r.Entry))
        .Select(r => r.Number - 1).Distinct().Order()];

    [RelayCommand]
    private Task ImportSrtAsync() => GuardAsync(async () =>
    {
        if (Dialogs.OpenFile("Chọn file phụ đề SRT", "SRT (*.srt)|*.srt") is not { } file) return;
        Load(await editing.OpenSrtAsync(file));
        Status = $"Đã nhập {_entries.Count} câu từ {Path.GetFileName(file)}.";
    });

    [RelayCommand]
    private Task ExportSrtAsync() => GuardAsync(async () =>
    {
        if (_entries.Count == 0) throw new InvalidOperationException("Chưa có phụ đề nào để xuất.");
        if (Dialogs.SaveFile("Lưu file SRT", "SRT (*.srt)|*.srt", "subtitles.srt") is not { } file) return;
        await editing.SaveSrtAsync(_entries, file, useTranslation: ShowTranslation);
        _dirty = false;
        Status = $"Đã lưu: {file}";
    });

    [RelayCommand]
    private void AddLine()
    {
        _dirty = true;
        var after = SelectedIndex;
        if (after < 0)
        {
            _entries = SubtitleEditing.Add(_entries);
            InsertRow(_entries.Count - 1);
            return;
        }

        // Chèn vào khoảng giữa câu đang chọn và câu sau; không còn chỗ thì cho chồng nhẹ lên câu sau thay vì từ chối.
        var prev = _entries[after];
        var start = prev.End;
        var end = after + 1 < _entries.Count && _entries[after + 1].Start - start >= 0.3 ? _entries[after + 1].Start : start + 2.5;
        var list = _entries.ToList();
        list.Insert(after + 1, new SubtitleEntry(Math.Round(start, 3), Math.Round(end, 3), "(Câu thoại mới)", "(Bản dịch mới)"));
        _entries = list;
        InsertRow(after + 1);
    }

    [RelayCommand]
    private Task DeleteLineAsync() => GuardAsync(async () =>
    {
        var picked = SelectedIndices;
        if (picked.Count > 1)
        {
            if (!await Dialogs.ConfirmAsync("Xoá câu", $"Xoá {picked.Count} câu đã chọn?", "Xoá")) return;
            var keep = _entries.Where((_, i) => !picked.Contains(i)).ToList();
            Commit(keep, Math.Min(picked[0], keep.Count - 1));
            Status = $"Đã xoá {picked.Count} câu.";
            return;
        }

        DeleteSelectedLine();
    });

    private void DeleteSelectedLine()
    {
        if (SelectedIndex < 0) return;
        _dirty = true;
        var removed = SelectedIndex;
        _entries = SubtitleEditing.Remove(_entries, removed);
        SelectedRow = null;
        Rows.RemoveAt(removed);
        Renumber(removed);
        CountText = $"Tổng số câu: {_entries.Count}";
        EditStart = EditEnd = EditText = EditTranslation = "";
    }

    [RelayCommand]
    private void SaveLine()
    {
        var index = SelectedIndex;
        if (index < 0)
        {
            Dialogs.Info("Chưa chọn câu", "Chọn câu cần sửa trong danh sách trước.");
            return;
        }

        Save(index);
    }

    private bool Save(int index)
    {
        try
        {
            var entry = _entries[index] with
            {
                Start = SubtitleEditing.ParseTime(EditStart), End = SubtitleEditing.ParseTime(EditEnd),
                Text = EditText.Trim(), Translation = EditTranslation.Trim()
            };
            _entries = SubtitleEditing.Update(_entries, index, entry);
            _dirty = true;
            if (SelectedIndex == index) RefreshRow(index);
            else Rows[index] = new SubtitleRow(index + 1, _entries[index]);
            Status = $"Đã cập nhật câu {index + 1}.";
            return true;
        }
        catch (Exception ex) when (ex is FormatException or ArgumentException)
        {
            Dialogs.Error(ex.Message);
            return false;
        }
    }

    /// <summary>Lưu ô sửa đang dở trước thao tác hàng loạt (nạp lại danh sách sẽ làm mất ô đó); false khi ô sai định dạng.</summary>
    private bool FlushEdit() => SelectedRow is not { } row || !HasPendingEdit(row) || Save(SelectedIndex);

    private void Commit(IReadOnlyList<SubtitleEntry> list, int select)
    {
        _entries = list;
        _dirty = true;
        Refresh(select);
    }

    [RelayCommand]
    private void SetStartFromPlayhead() => SetEdgeFromPlayhead(start: true);

    [RelayCommand]
    private void SetEndFromPlayhead() => SetEdgeFromPlayhead(start: false);

    private void SetEdgeFromPlayhead(bool start)
    {
        if (SelectedIndex < 0)
        {
            Dialogs.Info("Chưa chọn câu", "Chọn câu cần chỉnh mốc trong danh sách trước.");
            return;
        }

        var time = SubtitleEditing.FormatTime(Playhead);
        if (start) EditStart = time; else EditEnd = time;
        Save(SelectedIndex);
    }

    [RelayCommand]
    private Task ShiftTimesAsync() => GuardAsync(async () =>
    {
        if (_entries.Count == 0) throw new InvalidOperationException("Chưa có phụ đề nào để dời.");
        if (!FlushEdit()) return;
        var picked = SelectedIndices;
        var form = new ShiftForm(picked.Count, Math.Max(SelectedIndex, 0) + 1, _entries.Count);
        if (!await Dialogs.ShowFormAsync("Dời thời gian", form.Content, "Dời")) return;
        if (!double.TryParse(form.Seconds.Trim().Replace(',', '.'), NumberStyles.Float, CultureInfo.InvariantCulture, out var delta) || !double.IsFinite(delta))
            throw new InvalidOperationException($"Số giây không hợp lệ: '{form.Seconds}'.");
        Func<int, bool> inRange;
        if (form.OnlySelected) inRange = picked.Contains;
        else
        {
            if (!int.TryParse(form.FromNumber.Trim(), out var from) || from < 1 || from > _entries.Count)
                throw new InvalidOperationException($"Số câu phải từ 1 đến {_entries.Count}.");
            inRange = i => i >= from - 1;
        }

        var count = Enumerable.Range(0, _entries.Count).Count(inRange);
        var applied = Math.Max(delta, -_entries.Where((_, i) => inRange(i)).Min(e => e.Start));
        var shift = TimeSpan.FromSeconds(applied);
        Commit([.. _entries.Select((e, i) => !inRange(i) ? e : e with
        {
            Start = Math.Round(e.Start + applied, 3), End = Math.Round(e.End + applied, 3),
            Words = e.Words?.Select(w => w with { Start = w.Start + shift, End = w.End + shift }).ToList()
        })], SelectedIndex);
        Status = $"Đã dời {count} câu {applied:+0.###;-0.###;0} giây" + (applied != delta ? " (chặn ở mốc 0)." : ".");
    });

    [RelayCommand]
    private void MergeWithNext()
    {
        var at = SelectedIndex;
        if (at < 0 || at + 1 >= _entries.Count)
        {
            Dialogs.Info("Không gộp được", "Chọn một câu không phải câu cuối để gộp với câu sau.");
            return;
        }

        if (!FlushEdit()) return;
        var a = _entries[at];
        var b = _entries[at + 1];
        var merged = new SubtitleEntry(a.Start, Math.Max(a.End, b.End), $"{a.Text} {b.Text}".Trim(),
            $"{a.Translation} {b.Translation}".Trim(), a.Words is { } wa && b.Words is { } wb ? [.. wa, .. wb] : null);
        var list = _entries.ToList();
        list.RemoveAt(at + 1);
        list[at] = merged;
        Commit(list, at);
        Status = $"Đã gộp câu {at + 1} với câu {at + 2}.";
    }

    [RelayCommand]
    private void SplitLine()
    {
        var at = SelectedIndex;
        if (at < 0)
        {
            Dialogs.Info("Chưa chọn câu", "Chọn câu cần tách trong danh sách trước.");
            return;
        }

        if (!FlushEdit()) return;
        var entry = _entries[at];
        var text = entry.Text;
        var cut = EditTextCaret > 0 && EditTextCaret < text.Length ? EditTextCaret : NearestSpace(text, text.Length / 2);
        var first = text[..cut].Trim();
        var second = text[cut..].Trim();
        if (first.Length == 0 || second.Length == 0)
        {
            Dialogs.Error("Không tìm được chỗ tách: câu quá ngắn hoặc không có khoảng trắng. Đặt con trỏ vào ô lời gốc rồi bấm lại.");
            return;
        }

        var ratio = (double)first.Length / (first.Length + second.Length);
        var mid = Math.Round(entry.Start + (entry.End - entry.Start) * ratio, 3);
        var translation = entry.Translation;
        var tCut = string.IsNullOrWhiteSpace(translation) ? 0 : NearestSpace(translation, (int)(translation.Length * ratio));
        // Mốc từng từ chỉ khớp câu gốc nguyên vẹn nên hai nửa bỏ mốc từ (cùng quy tắc với Update khi sửa lời gốc).
        var list = _entries.ToList();
        list[at] = new SubtitleEntry(entry.Start, mid, first, translation[..tCut].Trim());
        list.Insert(at + 1, new SubtitleEntry(mid, entry.End, second, translation[tCut..].Trim()));
        Commit(list, at);
        Status = $"Đã tách câu {at + 1} thành hai câu.";
    }

    /// <summary>Vị trí khoảng trắng gần `target` nhất (cắt ngay sau đó); không có khoảng trắng thì giữ nguyên `target`.</summary>
    private static int NearestSpace(string text, int target)
    {
        var best = -1;
        for (var i = 0; i < text.Length; i++)
            if (char.IsWhiteSpace(text[i]) && (best < 0 || Math.Abs(i - target) < Math.Abs(best - target))) best = i;
        return best < 0 ? Math.Clamp(target, 0, text.Length) : best + 1;
    }

    [RelayCommand]
    private Task FindReplaceAsync() => GuardAsync(async () =>
    {
        if (_entries.Count == 0) throw new InvalidOperationException("Chưa có phụ đề nào để tìm.");
        if (!FlushEdit()) return;
        var form = new FindReplaceForm(ShowTranslation);
        (List<SubtitleEntry> List, int Total, int Lines) Run() =>
            ReplaceInEntries(form.Find, form.With, form.InText, form.InTranslation, form.Comparison);
        bool Evaluate()
        {
            var r = Run();
            form.SetCount(r.Total, r.Lines);
            return r.Total > 0;
        }

        // Số chỗ khớp hiện ngay khi gõ nên không cần hộp xác nhận thứ hai; nút chỉ bật khi có chỗ để thay.
        if (!await Dialogs.ShowFormAsync("Tìm và thay thế", form.Content, "Thay tất cả", enable =>
            {
                enable(false);
                form.Changed += () => enable(Evaluate());
            })) return;
        var (result, total, lines) = Run();
        Commit(result, SelectedIndex);
        Status = $"Đã thay {total} chỗ trong {lines} câu.";
        Dialogs.Info("Đã thay thế", Status);
    });

    private (List<SubtitleEntry> List, int Total, int Lines) ReplaceInEntries(string find, string with, bool inText, bool inTranslation, StringComparison cmp)
    {
        var total = 0;
        var lines = 0;
        var result = new List<SubtitleEntry>(_entries.Count);
        if (find.Length == 0) return (result, 0, 0);
        foreach (var e in _entries)
        {
            var (text, n1) = inText ? ReplaceAll(e.Text, find, with, cmp) : (e.Text, 0);
            var (translation, n2) = inTranslation ? ReplaceAll(e.Translation, find, with, cmp) : (e.Translation, 0);
            total += n1 + n2;
            if (n1 + n2 > 0) lines++;
            // Đổi lời gốc thì mốc từng từ không còn khớp.
            result.Add(n1 + n2 == 0 ? e : e with { Text = text, Translation = translation, Words = n1 > 0 ? null : e.Words });
        }

        return (result, total, lines);
    }

    private static (string Result, int Count) ReplaceAll(string source, string find, string with, StringComparison cmp)
    {
        var sb = new StringBuilder();
        var from = 0;
        var count = 0;
        for (var at = source.IndexOf(find, cmp); at >= 0; at = source.IndexOf(find, from, cmp))
        {
            sb.Append(source, from, at - from).Append(with);
            from = at + find.Length;
            count++;
        }

        return (sb.Append(source, from, source.Length - from).ToString(), count);
    }

    [RelayCommand]
    private void BrowseSource()
    {
        if (Dialogs.OpenFile("Chọn video nguồn", "Media|*.mp4;*.mkv;*.mov;*.avi;*.flv;*.ts;*.webm;*.mp3;*.wav|Tất cả|*.*") is { } file) SourceVideo = file;
    }

    /// <summary>Bóc phụ đề gốc bằng ASR (pipeline `subtitles`, không dịch) rồi nạp vào bảng.</summary>
    [RelayCommand]
    private async Task TranscribeAsync()
    {
        if (!File.Exists(SourceVideo)) { Dialogs.Error("Chọn video nguồn để bóc phụ đề."); return; }
        var options = new LocalizeOptions { Translate = false, BurnSubtitles = false, UseEditedSubtitles = false, TargetLanguage = TargetLanguage?.Code ?? "vi" };
        var job = await RunJobAsync(ct => localize.StartSubtitlesAsync(SourceVideo, options, ct), "Đang bóc phụ đề…");
        if (job is null || PipelineResult.Value(job.Result, "segmentsFile") is not { } file) return;
        await GuardAsync(async () =>
        {
            Load(await SubtitleEntries.ReadAsync(file));
            Status = $"Đã bóc {_entries.Count} câu.";
        });
    }

    [RelayCommand]
    private Task TranslateLineAsync() => GuardAsync(async () =>
    {
        var row = SelectedRow;
        var original = EditText;
        var translated = await editing.TranslateLineAsync(original, TargetLanguage?.Code ?? "vi");
        // Kết quả đến muộn chỉ áp nếu người dùng vẫn đang ở đúng câu đó.
        if (SelectedRow == row && EditText == original) EditTranslation = translated;
    });

    [RelayCommand]
    private async Task TranslateAllAsync()
    {
        if (_entries.Count == 0) return;
        await RunDirectAsync(async (_, ct) =>
        {
            var keep = SelectedIndex;
            _entries = await editing.TranslateAllAsync(_entries, "auto", TargetLanguage?.Code ?? "vi", ct: ct);
            _dirty = true;
            Refresh(keep);
            Status = $"Đã dịch {_entries.Count} câu.";
        }, "Đang dịch cả file…");
    }

    [RelayCommand]
    private Task PreviewLineAsync(CancellationToken ct) => GuardAsync(async () =>
    {
        if (SelectedRow is not { } row) throw new InvalidOperationException("Chọn câu muốn nghe thử.");
        var entry = row.Entry with { Text = EditText, Translation = EditTranslation };
        player.Play(await editing.PreviewLineAsync(entry, TargetLanguage?.Code ?? "vi", ct));
    });

    /// <summary>Dừng cả khi giọng còn đang tạo: nút loa bị khoá trong lúc chờ nên nút dừng phải huỷ được lượt đó.</summary>
    [RelayCommand]
    private void StopAudio()
    {
        PreviewLineCommand.Cancel();
        player.Stop();
    }

    [RelayCommand]
    private Task ApplyToProjectAsync() => GuardAsync(async () =>
    {
        if (!File.Exists(SourceVideo)) throw new InvalidOperationException("Chọn video nguồn của dự án lồng tiếng trước.");
        await editing.ApplyToProjectAsync(SourceVideo, _entries);
        _dirty = false;
        Dialogs.Info("Đã áp dụng", $"Đã lưu {_entries.Count} câu vào dự án của {Path.GetFileName(SourceVideo)}; S01 sẽ dùng thay cho ASR.");
    });

    /// <summary>Mở lại phụ đề đã lưu cho video nguồn (nếu có).</summary>
    [RelayCommand]
    private Task LoadSavedAsync() => GuardAsync(async () =>
    {
        if (!File.Exists(SourceVideo)) throw new InvalidOperationException("Chọn video nguồn trước.");
        Load(await localize.LoadSavedSubtitlesAsync(SourceVideo) ?? throw new InvalidOperationException("Video này chưa có phụ đề đã lưu."));
    });
}
