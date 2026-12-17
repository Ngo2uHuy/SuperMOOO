using System.Windows.Media;
using SuperMOOO.Social.Download;
using SuperMOOO.Social.Platforms;

namespace SuperMOOO.App.Features.S09;

/// <summary>Một dòng ở bảng kết quả chung, dù nguồn là crawl, danh sách yt-dlp hay một liên kết đơn.</summary>
public sealed partial class ResultRow(string url) : ObservableObject
{
    public string Url { get; } = url;
    public string Kind { get; init; } = "video";
    public string? ExternalId { get; set; }
    public long ContentId { get; set; }
    public string Platform { get; set; } = "";
    public string? Title { get; set; }
    public string? Author { get; set; }
    public DateTimeOffset? PublishedAt { get; set; }
    public TimeSpan? DurationValue { get; set; }
    public long? ViewCount { get; set; }
    public long? LikeCount { get; set; }
    public long? CommentCount { get; set; }
    public string? ThumbnailUrl { get; set; }

    [ObservableProperty]
    public partial bool IsChecked { get; set; }

    [ObservableProperty]
    public partial ImageSource? Thumb { get; set; }

    public event Action? CheckedChanged;

    partial void OnIsCheckedChanged(bool value) => CheckedChanged?.Invoke();

    public string DisplayTitle => string.IsNullOrWhiteSpace(Title) ? Url : Title;
    public string PlatformName => PlatformRegistry.Find(Platform)?.Name ?? Platform;
    public string AuthorText => Author ?? "";
    public string Published => PublishedAt?.ToLocalTime().ToString("dd/MM/yyyy") ?? "";
    public string Views => ViewCount?.ToString("N0") ?? "";
    public string Likes => LikeCount?.ToString("N0") ?? "";
    public string Comments => CommentCount?.ToString("N0") ?? "";
    public string Duration => DurationValue is { } d ? d.ToString(d.TotalHours >= 1 ? @"h\:mm\:ss" : @"m\:ss") : "";

    /// <summary>Báo cả dòng đổi sau khi cập nhật các trường thường (không phải ObservableProperty).</summary>
    public void Touch() => OnPropertyChanged(string.Empty);

    public static ResultRow FromContent(ContentItem i) => new(i.Url!)
    {
        Kind = i.Kind, ExternalId = i.ExternalId, ContentId = i.Id, Platform = i.Platform, Title = i.Title ?? i.Content, Author = i.AuthorName,
        PublishedAt = i.PublishedAt, DurationValue = i.Duration, ViewCount = i.ViewCount, LikeCount = i.LikeCount, CommentCount = i.CommentCount,
        ThumbnailUrl = i.ThumbnailUrl
    };

    public static ResultRow FromCatalog(CatalogEntry e, string? platform) => new(e.Url)
    {
        Platform = PlatformDetector.Detect(e.Url) ?? platform ?? "", Title = e.Title, Author = e.Author,
        PublishedAt = e.PublishedAt is { } p ? new DateTimeOffset(p) : null, DurationValue = e.Duration, ViewCount = e.ViewCount, ThumbnailUrl = e.ThumbnailUrl
    };

    public ContentItem ToContentItem() => new(string.IsNullOrEmpty(Platform) ? "other" : Platform, Kind, ExternalId ?? Url, Title, AuthorName: Author,
        Url: Url, ThumbnailUrl: ThumbnailUrl, PublishedAt: PublishedAt, Duration: DurationValue, ViewCount: ViewCount, LikeCount: LikeCount,
        CommentCount: CommentCount);
}
