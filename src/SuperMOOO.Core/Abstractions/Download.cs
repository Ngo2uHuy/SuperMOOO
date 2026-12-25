namespace SuperMOOO.Core.Abstractions;

public enum DownloadFormat { Best, Best4K, P1080, P720, P480, AudioBest, VideoMuted }
public sealed record DownloadRequest(string Url, string OutputFolder, DownloadFormat Format = DownloadFormat.Best,
    bool NoWatermark = true, string? CookiePlatform = null, TimeSpan? SectionStart = null, TimeSpan? SectionEnd = null);
public sealed record RemoteMediaInfo(string Url, string Platform, string? Id, string? Title, string? Author,
    TimeSpan? Duration, string? ThumbnailUrl, IReadOnlyDictionary<string, string> Extra);
public sealed record DownloadResult(string FilePath, long SizeBytes, RemoteMediaInfo Info);

public interface IDownloader
{
    Task<RemoteMediaInfo> GetInfoAsync(string url, CancellationToken ct);
    Task<DownloadResult> DownloadAsync(DownloadRequest request, IProgress<ProgressInfo>? progress, CancellationToken ct);
    /// <summary>Phụ đề do người đăng tải lên (không lấy phụ đề tự sinh) dạng SRT, ưu tiên theo thứ tự <paramref name="languages"/> (mẫu yt-dlp, "all" = mọi ngôn ngữ). Null nếu không có hoặc nguồn không đi qua yt-dlp.</summary>
    Task<string?> FetchSubtitleAsync(string url, IReadOnlyList<string> languages, CancellationToken ct);
}
