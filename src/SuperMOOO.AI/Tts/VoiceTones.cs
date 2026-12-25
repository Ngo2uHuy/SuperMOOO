using System.Globalization;

namespace SuperMOOO.AI.Tts;

/// <summary>Chất giọng riêng của một giọng: cao độ (nửa cung), độ ấm (dB vùng trầm), độ sáng (dB vùng cao).</summary>
public sealed record VoiceTone(double PitchSemitones = 0, double Warmth = 0, double Brightness = 0)
{
    public const double MaxPitch = 6, MaxGainDb = 6;

    public bool IsNeutral => Math.Abs(PitchSemitones) < 0.01 && Math.Abs(Warmth) < 0.01 && Math.Abs(Brightness) < 0.01;

    public VoiceTone Clamp() => new(Math.Clamp(PitchSemitones, -MaxPitch, MaxPitch), Math.Clamp(Warmth, -MaxGainDb, MaxGainDb),
        Math.Clamp(Brightness, -MaxGainDb, MaxGainDb));
}

// Section "tts.tones": khoá là voice id người dùng chọn (trước định tuyến ngôn ngữ), để một giọng giữ cùng chất giọng ở mọi màn.
public sealed class TtsVoiceToneSettings
{
    public Dictionary<string, VoiceTone> Voices { get; set; } = [];
}

/// <summary>Lưu và áp chất giọng sau khi TTS đọc xong; cache TTS giữ bản gốc nên đổi chất giọng không phải đọc lại.</summary>
[Service]
public sealed class VoiceToneService(ISettingsStore settings, IProcessRunner runner, IToolLocator tools)
{
    private const string Section = "tts.tones";

    public VoiceTone Get(string voiceId) =>
        settings.Get<TtsVoiceToneSettings>(Section).Voices.TryGetValue(voiceId, out var tone) ? tone : new VoiceTone();

    public Task SaveAsync(string voiceId, VoiceTone tone, CancellationToken ct = default)
    {
        var current = settings.Get<TtsVoiceToneSettings>(Section);
        var voices = new Dictionary<string, VoiceTone>(current.Voices);
        tone = tone.Clamp();
        if (tone.IsNeutral) voices.Remove(voiceId);
        else voices[voiceId] = tone;
        return settings.SetAsync(Section, new TtsVoiceToneSettings { Voices = voices }, ct);
    }

    /// <summary>
    /// Cao độ: asetrate rồi atempo bù để giữ thời lượng (±6 nửa cung nằm trong một tầng atempo 0,5–2). Độ ấm/độ sáng: lọc shelf
    /// bass 180 Hz / treble 4 kHz; có tăng dB thì thêm alimiter để giọng TTS vốn đã chuẩn hoá gần 0 dBFS không bị vỡ tiếng.
    /// </summary>
    public static string? Filter(VoiceTone tone, int sampleRate)
    {
        tone = tone.Clamp();
        if (tone.IsNeutral) return null;
        var chain = new List<string>();
        if (Math.Abs(tone.PitchSemitones) >= 0.01)
        {
            var k = Math.Pow(2, tone.PitchSemitones / 12);
            chain.Add($"asetrate={sampleRate}*{N(k)}");
            chain.Add($"aresample={sampleRate}");
            chain.Add($"atempo={N(1 / k)}");
        }

        if (Math.Abs(tone.Warmth) >= 0.01) chain.Add($"bass=g={N(tone.Warmth)}:f=180");
        if (Math.Abs(tone.Brightness) >= 0.01) chain.Add($"treble=g={N(tone.Brightness)}:f=4000");
        if (tone.Warmth > 0 || tone.Brightness > 0) chain.Add("alimiter=limit=0.95:level=disabled");
        return string.Join(',', chain);
    }

    /// <summary>Áp chất giọng lên file WAV (ghi đè); trả kết quả mới, hoặc nguyên kết quả cũ nếu chất giọng trung tính.</summary>
    public async Task<TtsResult> ApplyAsync(TtsResult result, VoiceTone tone, CancellationToken ct)
    {
        if (Filter(tone, result.SampleRate) is not { } filter) return result;
        var temp = result.Path + ".tone.wav";
        var run = await runner.RunAsync(new ProcessSpec(tools.Resolve(ToolKind.Ffmpeg),
            ["-y", "-hide_banner", "-loglevel", "error", "-i", result.Path, "-af", filter, "-ar", result.SampleRate.ToString(CultureInfo.InvariantCulture),
                "-c:a", "pcm_s16le", temp]), null, ct);
        if (run.ExitCode != 0 || !File.Exists(temp))
        {
            File.Delete(temp);
            throw new InvalidOperationException($"FFmpeg không áp được chất giọng: {string.Join(" | ", run.OutputTail.TakeLast(3))}");
        }

        File.Move(temp, result.Path, overwrite: true);
        var (duration, rate) = WavFile.DescribeFile(result.Path);
        return new TtsResult(result.Path, duration, rate);
    }

    private static string N(double value) => value.ToString("0.######", CultureInfo.InvariantCulture);
}
