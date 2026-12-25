namespace SuperMOOO.Workflows.Music;

public sealed class MusicProject
{
    public int Version { get; set; } = 1;
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public string Title { get; set; } = "Playlist mới";
    public string Theme { get; set; } = "";
    public string Description { get; set; } = "";
    public List<MusicTrack> Tracks { get; set; } = [];
    public MusicRenderOptions Render { get; set; } = new();
    public string? OutputVideoPath { get; set; }
    public string? OutputAudioPath { get; set; }
    public string? ThumbnailPath { get; set; }
    public string? MetadataPath { get; set; }
    public string? RenderFingerprint { get; set; }
    public List<MusicChapter> Chapters { get; set; } = [];
    public DateTimeOffset UpdatedAt { get; set; } = DateTimeOffset.UtcNow;
}

public sealed class MusicTrack
{
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public string Title { get; set; } = "Bài nhạc mới";
    public string Prompt { get; set; } = "";
    public string Lyrics { get; set; } = "";
    public bool Instrumental { get; set; } = true;
    public double Strength { get; set; } = 0.7;
    public string ImagePrompt { get; set; } = "";
    public string? ImagePath { get; set; }
    public string? ImageProviderId { get; set; }
    public string? ImageModel { get; set; }
    public string? AudioPath { get; set; }
    public string? SourceAudioPath { get; set; }
    public string ProviderId { get; set; } = "elevenlabs";
    public string? Model { get; set; }
    public int? Seed { get; set; }
    public double RequestedDurationSeconds { get; set; } = 120;
    public double DurationSeconds { get; set; }
    public string? NormalizedAudioPath { get; set; }
    public string? OutputVideoPath { get; set; }
    public string? ManifestPath { get; set; }
    public string? GenerationKey { get; set; }
    public string? ImageGenerationKey { get; set; }
    public string? LicenseNote { get; set; }
    public string? ProviderTaskId { get; set; }
}

public sealed class MusicRenderOptions
{
    public bool AudioOnly { get; set; }
    public int Height { get; set; } = 1080;
    public double CrossfadeSeconds { get; set; } = 3;
    public bool SlowPan { get; set; }
    public bool Waveform { get; set; }
    public bool ShowTitle { get; set; } = true;
    public bool ExportIndividualVideos { get; set; }
    public double TargetLufs { get; set; } = -16;
    /// <summary>Preset "Xuất cho"; null = video 16:9 theo Height như trước.</summary>
    public ExportSettings? Export { get; set; }
}

public sealed record MusicChapter(string TrackId, string Title, double StartSeconds, double DurationSeconds);
