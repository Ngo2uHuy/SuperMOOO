using System.IO;
using System.Collections.ObjectModel;
using SuperMOOO.App.Controls;
using SuperMOOO.App.Features.S09;
using SuperMOOO.Core.Jobs;
using SuperMOOO.Data.Repositories.Library;
using SuperMOOO.Infrastructure.Shell;
using SuperMOOO.Social.Download;
using SuperMOOO.Social.Library;
using SuperMOOO.Social.Platforms;

namespace SuperMOOO.App.Features.S12;

public sealed record LibraryRowView(LibraryEntry Entry)
{
    public long Id => Entry.Item.Id;
    public string Platform => Entry.Item.Platform;
    public string Title => Entry.Item.Title ?? Entry.Item.Url ?? "";
    public string Author => Entry.Item.AuthorName ?? "";
    public string Project => Entry.Item.Project ?? "";
    public string Campaign => Entry.Item.Campaign ?? "";
    public string Tags => string.Join(", ", Entry.Item.Tags);
    public string Favorite => Entry.Item.Favorite ? "★" : "";
    public string File => Entry.Item.LocalPath is null ? "" : Entry.FileMissing ? "Thiếu file" : "Có file";
}

[Service(ServiceLifetime.Transient)]
public sealed partial class LibraryViewModel(LibraryService library, IDialogService dialogs, ShellService shell, DownloadService downloads)
    : ObservableObject
{
    public IReadOnlyList<string> Platforms { get; } = ["all", .. PlatformRegistry.All.Where(p => p.Domains.Count > 0).Select(p => p.Id)];
    public ObservableCollection<LibraryRowView> Items { get; } = [];

    [ObservableProperty]
    public partial string SelectedPlatform { get; set; } = "all";

    [ObservableProperty]
    public partial string SearchText { get; set; } = "";

    [ObservableProperty]
    public partial bool FavoriteOnly { get; set; }

    [ObservableProperty]
    public partial LibraryRowView? Selected { get; set; }

    [ObservableProperty]
    public partial string EditProject { get; set; } = "";

    [ObservableProperty]
    public partial string EditCampaign { get; set; } = "";

    [ObservableProperty]
    public partial string EditTags { get; set; } = "";

    [ObservableProperty]
    public partial bool EditFavorite { get; set; }

    [ObservableProperty]
    public partial string? Status { get; set; }

    /// <summary>Danh sách đang hiện là kết quả "Kiểm tra file thiếu"; chỉ khi đó mới cho xoá hàng loạt.</summary>
    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(DeleteMissingCommand), nameof(RedownloadMissingCommand))]
    public partial bool ShowingMissing { get; set; }

    private int _searchVersion;

    partial void OnSelectedPlatformChanged(string value) => _ = SearchAsync();

    partial void OnSearchTextChanged(string value) => _ = SearchAsync();

    partial void OnFavoriteOnlyChanged(bool value) => _ = SearchAsync();

    partial void OnSelectedChanged(LibraryRowView? value)
    {
        EditProject = value?.Project ?? "";
        EditCampaign = value?.Campaign ?? "";
        EditTags = value?.Tags ?? "";
        EditFavorite = value?.Entry.Item.Favorite ?? false;
    }

    public async Task LoadAsync()
    {
        await SearchAsync();
    }

    [RelayCommand]
    private async Task SearchAsync()
    {
        var version = ++_searchVersion;
        ShowingMissing = false;
        var entries = await library.QueryAsync(new LibraryFilter(SelectedPlatform, Text: SearchText, Favorite: FavoriteOnly ? true : null, Limit: 500));
        if (version != _searchVersion) return;
        Show(entries);
        Status = $"{entries.Count} mục.";
    }

    [RelayCommand]
    private async Task FindMissingAsync()
    {
        var version = ++_searchVersion;
        var entries = await library.FindMissingFilesAsync();
        if (version != _searchVersion) return;
        Show(entries);
        ShowingMissing = entries.Count > 0;
        Status = $"{entries.Count} mục thiếu file.";
    }

    [RelayCommand(CanExecute = nameof(ShowingMissing))]
    private async Task DeleteMissingAsync()
    {
        var ids = Items.Where(r => r.Entry.FileMissing).Select(r => r.Id).ToList();
        if (ids.Count == 0 || !await dialogs.ConfirmAsync("Xoá các mục thiếu file", $"Xoá {ids.Count} mục thiếu file khỏi thư viện? Chỉ xoá bản ghi trong thư viện, không xoá file trên ổ đĩa.")) return;
        await library.DeleteAsync(ids);
        await SearchAsync();
        Status = $"Đã xoá {ids.Count} mục thiếu file.";
    }

    [RelayCommand(CanExecute = nameof(ShowingMissing))]
    private async Task RedownloadMissingAsync()
    {
        var rows = Items.Where(r => r.Entry.FileMissing && !string.IsNullOrWhiteSpace(r.Entry.Item.Url)).ToList();
        if (rows.Count == 0)
        {
            dialogs.Info("Tải lại", "Không có mục thiếu file nào còn liên kết nguồn để tải lại.");
            return;
        }

        if (!await dialogs.ConfirmAsync("Tải lại file thiếu", $"Tải lại {rows.Count} mục thiếu file từ liên kết nguồn, lưu vào thư mục cũ của từng file? Theo dõi ở khung Tác vụ của màn này.")) return;
        var queued = 0;
        using var owner = JobOwner.Begin(JobOwner.Screen("S12"));
        foreach (var row in rows)
        {
            try
            {
                // Thư mục cũ của file; tải xong job tự gắn lại file cho mục thư viện cùng URL.
                await downloads.EnqueueAsync(new DownloadJobRequest(row.Entry.Item.Url!, Folder: Path.GetDirectoryName(row.Entry.Item.LocalPath)));
                queued++;
            }
            catch (ArgumentException) { }
        }

        Status = $"Đã đưa {queued}/{rows.Count} mục vào hàng đợi tải.";
    }

    [RelayCommand]
    private async Task SaveAsync()
    {
        if (Selected is not { } row) return;
        var tags = EditTags.Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
        // Chuỗi rỗng không xoá được (null = giữ nguyên) nên chỉ gửi khi có nội dung; xoá nhãn dùng danh sách rỗng.
        await library.UpdateAsync(row.Id, new LibraryPatch(NullIfEmpty(EditProject), NullIfEmpty(EditCampaign), EditFavorite, tags));
        await SearchAsync();
        Status = "Đã lưu.";
    }

    [RelayCommand]
    private async Task DeleteAsync()
    {
        if (Selected is not { } row || !await dialogs.ConfirmAsync("Xoá mục thư viện", $"Xoá \"{row.Title}\" khỏi thư viện? File trên ổ đĩa được giữ.")) return;
        await library.DeleteAsync([row.Id]);
        await SearchAsync();
    }

    [RelayCommand]
    private void OpenFile()
    {
        try
        {
            if (Selected?.Entry.Item.LocalPath is { } path) shell.OpenFile(path);
        }
        catch (IOException ex)
        {
            dialogs.Error(ex.Message);
        }
    }

    private void Show(IReadOnlyList<LibraryEntry> entries)
    {
        // Giữ instance dòng đang chọn để ô nhãn/dự án đang sửa không bị xoá mỗi lần lọc lại.
        var selectedId = Selected?.Id;
        Items.Sync([.. entries.Select(e => new LibraryRowView(e))], r => r.Id.ToString(),
            r => (r.Title, r.Author, r.Project, r.Campaign, r.Tags, r.Favorite, r.File));
        if (selectedId is { } id && Selected?.Id != id) Selected = Items.FirstOrDefault(r => r.Id == id);
    }

    private static string? NullIfEmpty(string text) => string.IsNullOrWhiteSpace(text) ? null : text.Trim();
}
