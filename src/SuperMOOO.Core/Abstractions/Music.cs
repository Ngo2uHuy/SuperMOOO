namespace SuperMOOO.Core.Abstractions;

public sealed record MusicRequest(string Provider, string Prompt, string? Lyrics = null, int DurationSeconds = 120,
    bool Instrumental = true, string? ReferenceAudioPath = null, double Strength = 0.7, int? Seed = null, string? Model = null);

public sealed record MusicResult(string Path, string Provider, string Model, string? RemoteId, bool FromCache);

public sealed record MusicProviderInfo(string Id, string Name, bool SupportsReference, bool SupportsLyrics,
    int MinDurationSeconds, int MaxDurationSeconds, bool RequiresKey);
