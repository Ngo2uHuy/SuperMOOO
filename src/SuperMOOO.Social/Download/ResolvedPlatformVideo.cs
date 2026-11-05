namespace SuperMOOO.Social.Download;

public sealed record ResolvedPlatformVideo(RemoteMediaInfo Info, string MediaUrl, IReadOnlyDictionary<string, string> Headers);

public sealed class PlexDownloadSettings
{
    public string ServerUrl { get; set; } = "http://127.0.0.1:32400";
}
