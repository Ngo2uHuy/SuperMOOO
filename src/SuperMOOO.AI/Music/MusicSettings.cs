namespace SuperMOOO.AI.Music;

public sealed class MusicSettings
{
    public string AceStepUrl { get; set; } = "http://127.0.0.1:8001";
    public string ElevenModel { get; set; } = "music_v1";
    public string AceStepModel { get; set; } = "";
    public bool AceStepThinking { get; set; }
    public int CacheLimitMb { get; set; } = 2048;
}
