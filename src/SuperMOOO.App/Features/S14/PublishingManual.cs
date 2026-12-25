using System.IO;
using System.Runtime.InteropServices;
using SuperMOOO.App.Controls;
using SuperMOOO.Core.Publishing;
using SuperMOOO.Publishing.Contracts;

namespace SuperMOOO.App.Features.S14;

/// <summary>
/// "Đăng có hỗ trợ" cho tài khoản phiên web: app không upload, người dùng tự đăng trên trang của nền tảng (file, tiêu đề, mô tả lấy từ đây)
/// rồi dán link bài để đánh dấu đã đăng. Chỉ áp dụng bài AwaitingUser chưa có remote id (khác bài TikTok API chờ hoàn tất trong app).
/// </summary>
public sealed partial class PostsViewModel
{
    [ObservableProperty]
    public partial string ManualUrl { get; set; } = "";

    public bool IsManualSelected => Selected is { IsManual: true };

    [RelayCommand(CanExecute = nameof(IsManualSelected))]
    private async Task OpenUploadPageAsync()
    {
        if (await ManualDetailAsync() is not { } detail) return;
        if (!Enum.TryParse<SocialPlatform>(detail.Summary.Platform, out var platform)) return;
        // Chưa có cách mở trình duyệt bằng đúng hồ sơ phiên web không qua luồng đăng nhập của S23: mở trình duyệt mặc định.
        JobActions.OpenPath(ConnectionModes.ManualUploadUrl(platform), dialogs);
    }

    [RelayCommand(CanExecute = nameof(IsManualSelected))]
    private async Task OpenManualFileAsync()
    {
        if (await ManualDetailAsync() is not { } detail) return;
        var content = await contents.GetAsync(detail.Summary.ContentItemId, default);
        var path = content?.Assets.Where(a => a.Kind is MediaKind.Video or MediaKind.Image).OrderBy(a => a.Id).Select(a => a.StoredPath).FirstOrDefault();
        if (path is null || !File.Exists(path))
        {
            dialogs.Error("Không tìm thấy file media của bài trong kho.");
            return;
        }
        JobActions.OpenPath("/select,\"" + path + "\"", dialogs);
    }

    [RelayCommand(CanExecute = nameof(IsManualSelected))]
    private async Task CopyManualTitleAsync()
    {
        if (await ManualDetailAsync() is { } detail) Copy(detail.Summary.Title, "Đã sao chép tiêu đề.");
    }

    [RelayCommand(CanExecute = nameof(IsManualSelected))]
    private async Task CopyManualDescriptionAsync()
    {
        if (await ManualDetailAsync() is not { } detail) return;
        var text = detail.Description.Trim();
        // Hashtag từ thẻ, bỏ thẻ đã có sẵn trong mô tả (giống caption khi đăng qua API).
        var tags = detail.Tags.Select(t => "#" + string.Concat(t.Where(c => !char.IsWhiteSpace(c) && c != '#')))
            .Where(t => t.Length > 1 && !text.Contains(t, StringComparison.OrdinalIgnoreCase))
            .Distinct(StringComparer.OrdinalIgnoreCase).ToList();
        if (tags.Count > 0) text = text.Length == 0 ? string.Join(' ', tags) : text + "\n\n" + string.Join(' ', tags);
        Copy(text, "Đã sao chép mô tả và hashtag.");
    }

    [RelayCommand(CanExecute = nameof(IsManualSelected))]
    private async Task CompleteManualAsync()
    {
        if (Selected is not { IsManual: true } row) return;
        if (string.IsNullOrWhiteSpace(ManualUrl))
        {
            dialogs.Error("Dán link bài đã đăng trên nền tảng trước.");
            return;
        }
        if (!await postActions.GuardAsync(() => publications.CompleteManualAsync(row.Id, ManualUrl, default))) return;
        ManualUrl = "";
        dialogs.Info("Đăng thủ công", $"Đã đánh dấu \"{row.Title}\" là đã đăng.");
        await LoadAsync();
    }

    private async Task<PublicationDetailDto?> ManualDetailAsync()
    {
        if (Selected is not { IsManual: true } row) return null;
        try
        {
            return await publications.GetAsync(new PublicationIdRequest(row.Id), default);
        }
        catch (PublishingException ex)
        {
            dialogs.Error(ex.Message);
            return null;
        }
    }

    private void Copy(string text, string done)
    {
        if (string.IsNullOrEmpty(text))
        {
            dialogs.Error("Không có nội dung để sao chép.");
            return;
        }
        try
        {
            System.Windows.Clipboard.SetText(text);
            dialogs.Info("Sao chép", done);
        }
        catch (ExternalException ex)
        {
            dialogs.Error("Không sao chép được: " + ex.Message);
        }
    }
}
