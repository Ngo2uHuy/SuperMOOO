using System.Buffers.Binary;
using SuperMOOO.AI.Tts;

namespace SuperMOOO.Workflows.Karaoke;

/// <summary>
/// Vùng có tiếng hát trên track giọng đã tách (RMS 10 ms). Dùng để bỏ đoạn ASR rơi vào chỗ im lặng (ảo giác), tìm đoạn hát mà Whisper bỏ sót
/// để nhận diện lại, và chỉnh mốc từ: vệt tô chỉ chạy trên phần có tiếng, chỗ lấy hơi là khoảng nghỉ.
/// </summary>
public sealed class VocalActivity
{
    public const double Frame = 0.01;
    // Chỗ tiếng hát bật lên: trũng 150 ms trước khung, đỉnh 100 ms sau khung. Từ giữa dòng cần chênh nhiều hơn: nốt ngân dài hay có bè
    // chen vào giữa (đo: 12 dB dời nhầm một từ 1,2 s).
    private const int Valley = 15, Peak = 10;
    private const double LineStartRise = 12, GluedRise = 15;
    private readonly byte[] _wav;
    private readonly WavFormat _format;
    private readonly int _offset, _length;
    private readonly bool[] _voiced;
    private readonly double[] _db;
    private readonly double _threshold;

    private VocalActivity(byte[] wav, WavFormat format, int offset, int length, bool[] voiced, double[] db, double threshold)
    {
        (_wav, _format, _offset, _length, _voiced, _db, _threshold) = (wav, format, offset, length, voiced, db, threshold);
    }

    public double Duration => _voiced.Length * Frame;

    /// <summary>Chỉ đọc WAV PCM 16-bit (track giọng do ffmpeg ghi); định dạng khác trả null để bên gọi bỏ qua bước tinh chỉnh.</summary>
    public static VocalActivity? Read(string path)
    {
        var wav = File.ReadAllBytes(path);
        var (format, offset, length) = WavFile.Parse(wav);
        if (format.BitsPerSample != 16 || format.Channels <= 0 || format.SampleRate <= 0) return null;
        var frame = format.Channels * 2;
        var window = Math.Max(1, (int)(format.SampleRate * Frame));
        var count = length / frame / window;
        if (count == 0) return null;
        var db = new double[count];
        for (var w = 0; w < count; w++)
        {
            double sum = 0;
            var span = wav.AsSpan(offset + w * window * frame, window * frame);
            for (var i = 0; i < span.Length; i += 2)
            {
                double s = BinaryPrimitives.ReadInt16LittleEndian(span[i..]) / 32768.0;
                sum += s * s;
            }

            db[w] = 10 * Math.Log10(sum / (span.Length / 2) + 1e-10);
        }

        // Ngưỡng tương đối theo đỉnh bài (giọng mix to/nhỏ khác nhau), sàn -45 dB để phần nhạc rò sau tách (~-50 dB trở xuống) không tính là hát.
        var sorted = db.Order().ToArray();
        var threshold = Math.Max(-45, sorted[(int)(sorted.Length * 0.95)] - 30);
        var voiced = db.Select(d => d > threshold).ToArray();
        // Lấp lỗ < 60 ms giữa hai khung có tiếng (phụ âm tắc, rung giọng).
        for (int i = 0, last = -1; i < voiced.Length; i++)
        {
            if (!voiced[i]) continue;
            if (last >= 0 && i - last > 1 && i - last <= 6) Array.Fill(voiced, true, last + 1, i - last - 1);
            last = i;
        }

        return new VocalActivity(wav, format, offset, length, voiced, db, threshold);
    }

    private int Index(double t) => Math.Clamp((int)Math.Round(t / Frame), 0, _voiced.Length);

    public double VoicedRatio(double start, double end)
    {
        int a = Index(start), b = Index(end);
        if (b <= a) return 0;
        var n = 0;
        for (var i = a; i < b; i++) if (_voiced[i]) n++;
        return (double)n / (b - a);
    }

    /// <summary>Các đoạn hát (khung có tiếng cách nhau &lt; 0,8 s gộp một) không giao với vùng đã có chữ, có ít nhất <paramref name="minVoiced"/> giây tiếng.</summary>
    public List<(double Start, double End)> Uncovered(IEnumerable<(double Start, double End)> covered, double minVoiced)
    {
        var free = (bool[])_voiced.Clone();
        foreach (var (s, e) in covered)
        {
            int a = Index(s - 0.3), b = Index(e + 0.3);
            if (b > a) Array.Fill(free, false, a, b - a);
        }

        var result = new List<(double, double)>();
        int start = -1, last = -1, count = 0;
        for (var i = 0; i < free.Length; i++)
        {
            if (!free[i]) continue;
            if (start >= 0 && i - last > 80) Flush();
            if (start < 0) start = i;
            last = i;
            count++;
        }

        Flush();
        return result;

        void Flush()
        {
            if (start >= 0 && count * Frame >= minVoiced) result.Add((start * Frame, (last + 1) * Frame));
            (start, last, count) = (-1, -1, 0);
        }
    }

    /// <summary>WAV của đoạn [start, end] (cùng định dạng track giọng) để nhận diện lại riêng đoạn đó.</summary>
    public byte[] Clip(double start, double end)
    {
        var frame = _format.Channels * 2;
        var total = _length / frame;
        var a = Math.Clamp((long)(start * _format.SampleRate), 0, total);
        var b = Math.Clamp((long)(end * _format.SampleRate), a, total);
        return WavFile.FromPcm16(_wav.AsSpan(_offset + (int)(a * frame), (int)((b - a) * frame)), _format.SampleRate, _format.Channels);
    }

    /// <summary>
    /// Chỉnh mốc từ theo tiếng hát: đầu từ rơi vào chỗ lặng thì dời tới khung có tiếng đầu tiên (≤ 0,4 s); đuôi từ kéo qua chỗ lặng &gt; 0,15 s
    /// thì cắt về hết tiếng, để \kf chỉ tô phần hát và chỗ nghỉ thành \k rỗng. Chuỗi từ nội suy (Probability = 0) rải theo vùng có tiếng thay vì chia đều.
    /// </summary>
    public IReadOnlyList<SubtitleCue> Refine(IReadOnlyList<SubtitleCue> cues)
    {
        var result = new List<SubtitleCue>(cues.Count);
        for (var n = 0; n < cues.Count; n++)
        {
            var cue = cues[n];
            if (cue.Words is not { Count: > 0 } source) { result.Add(cue); continue; }
            var words = source.Select(w => (Start: w.Start.TotalSeconds, End: w.End.TotalSeconds, w.Text, w.Probability)).ToList();
            for (var i = 0; i < words.Count;)
            {
                var j = i;
                while (j < words.Count && words[j].Probability == 0) j++;
                if (j - i >= 2) Spread(words, i, j);
                i = Math.Max(j, i + 1);
            }

            // Mốc đầu dòng có thể từ LRC/nội suy (không qua SnapOnsets của transcript).
            SnapStarts(words);

            for (var i = 0; i < words.Count; i++)
            {
                var (s, e, text, p) = words[i];
                if (e <= s) continue;
                int a = Index(s), b = Index(e);
                if (a < _voiced.Length && !_voiced[a])
                {
                    var limit = Math.Min(b, Index(s + 0.4));
                    var k = a;
                    while (k < limit && !_voiced[k]) k++;
                    if (k < limit) { s = k * Frame; a = k; }
                }

                var z = b - 1;
                while (z > a && (z >= _voiced.Length || !_voiced[z])) z--;
                if (z > a && e - (z + 1) * Frame > 0.15) e = Math.Max(s + 0.08, (z + 1) * Frame + 0.03);
                words[i] = (s, Math.Min(e, words[i].End), text, p);
            }

            // Whisper cắt từ cuối dòng khi nốt còn ngân (đo trên bài 296 s: sớm 0,5–1,5 s ở 1/4 số dòng) nên vệt tô chạy xong trước khi hát xong.
            var next = n + 1 < cues.Count ? cues[n + 1].Start.TotalSeconds : Duration;
            words[^1] = words[^1] with { End = HeldEnd(words[^1].Start, words[^1].End, next - 0.1) };

            var timings = words.Select(w => new WordTiming(TimeSpan.FromSeconds(w.Start), TimeSpan.FromSeconds(w.End), w.Text, w.Probability)).ToList();
            result.Add(cue with { Start = timings[0].Start, End = timings.Max(w => w.End), Words = timings });
        }

        return result;
    }

    /// <summary>
    /// Whisper hay kéo đầu từ đầu câu về sát cuối câu trước (từ đầu dài bất thường, có khi cách từ sau vài giây), còn track giọng thì liền
    /// tiếng (ngân, bè, vang) nên mốc không rơi vào chỗ lặng để <see cref="Refine"/> dời. Đo trên bài 296 s: 2/3 số dòng bắt đầu sớm 0,4–0,8 s,
    /// lệch trung vị (LRC đã bù) cũng sớm 0,5 s. Gọi trước khi khớp lời để lệch LRC tính trên mốc đã chỉnh.
    /// </summary>
    public Transcript SnapOnsets(Transcript transcript) => transcript with
    {
        Segments = [.. transcript.Segments.Select(s =>
        {
            if (s.Words is not { Count: > 0 } source) return s;
            var words = source.Select(w => (Start: w.Start.TotalSeconds, End: w.End.TotalSeconds, w.Text, w.Probability)).ToList();
            SnapStarts(words);
            var timings = source.Select((w, i) => w with { Start = TimeSpan.FromSeconds(words[i].Start), End = TimeSpan.FromSeconds(words[i].End) }).ToList();
            return s with { Start = timings[0].Start > s.Start ? timings[0].Start : s.Start, Words = timings };
        })]
    };

    /// <summary>
    /// Từ đầu dòng/đoạn, hoặc từ dài (≥ 0,7 s) dính liền từ trước: dời đầu từ tới chỗ tiếng hát bật lên rõ nhất nằm giữa đầu từ và đầu từ sau
    /// (từ lẻ loi bị đặt trước cả câu thì dời về sát từ sau). Không có chỗ bật lên đủ rõ thì giữ mốc của Whisper.
    /// </summary>
    private void SnapStarts(List<(double Start, double End, string Text, double Probability)> words)
    {
        for (var i = 0; i < words.Count; i++)
        {
            var (s, e, text, p) = words[i];
            var glued = i > 0 && s - words[i - 1].End < 0.05 && e - s >= 0.7;
            if (i > 0 && !glued) continue;
            var next = i + 1 < words.Count ? words[i + 1].Start : (double?)null;
            if (Onset(s, (next ?? e) - 0.1, i == 0 ? LineStartRise : GluedRise) is not { } t || t - s < 0.15) continue;
            words[i] = (t, e >= t + 0.1 ? e : Math.Min(next ?? double.MaxValue, t + 0.4), text, p);
        }
    }

    /// <summary>Đuôi từ theo nốt ngân: tiếng còn ≥ mức trung vị của từ − 6 dB (bỏ qua trũng ≤ 50 ms), thêm tối đa 1,5 s, không quá <paramref name="limit"/>.</summary>
    private double HeldEnd(double start, double end, double limit)
    {
        int a = Index(start), b = Index(end);
        if (b - a < 5 || b >= _db.Length) return end;
        var level = _db[a..b].Order().ElementAt((b - a) / 2) - 6;
        int stop = Math.Min(Index(Math.Min(limit, end + 1.5)), _db.Length), last = b - 1;
        for (var k = b; k < stop && k - last <= 5; k++)
            if (_db[k] >= level) last = k;
        return last >= b ? (last + 1) * Frame : end;
    }

    /// <summary>Khung bật lên mạnh nhất trong [from, to): trũng → đỉnh chênh ≥ <paramref name="minRise"/> dB, đỉnh đủ to để tính là hát; mốc = khung đầu vượt nửa đường.</summary>
    private double? Onset(double from, double to, double minRise)
    {
        // Bắt đầu sớm hơn một nhịp đỉnh để gọi lại trên mốc đã chỉnh vẫn thấy đúng chỗ bật lên đó (không dời thêm lần nữa).
        int a = Math.Max(Index(from) - Peak, Valley), b = Math.Min(Index(to), _db.Length - Peak);
        var best = 0.0;
        var at = -1;
        for (var k = a; k < b; k++)
        {
            double low = double.MaxValue, high = double.MinValue;
            for (var x = k - Valley; x < k; x++) low = Math.Min(low, _db[x]);
            for (var x = k; x < k + Peak; x++) high = Math.Max(high, _db[x]);
            var half = low + (high - low) / 2;
            if (high - low < minRise || high - low <= best || high <= _threshold || _db[k] >= half) continue;
            var j = k;
            while (_db[j] < half) j++;
            (best, at) = (high - low, j);
        }

        return at < 0 ? null : at * Frame;
    }

    /// <summary>Chia lại các từ [i, j) theo độ dài chữ trên những khung có tiếng trong khoảng của chúng.</summary>
    private void Spread(List<(double Start, double End, string Text, double Probability)> words, int i, int j)
    {
        int a = Index(words[i].Start), b = Index(words[j - 1].End);
        var frames = Enumerable.Range(a, Math.Max(0, Math.Min(b, _voiced.Length) - a)).Where(k => _voiced[k]).ToList();
        if (frames.Count < (j - i) * 8) return;
        var weights = words.GetRange(i, j - i).Select(w => (double)Math.Max(1, w.Text.Trim().Length)).ToList();
        var total = weights.Sum();
        var cum = 0.0;
        for (var k = i; k < j; k++)
        {
            var first = frames[(int)Math.Min(frames.Count - 1, cum / total * frames.Count)];
            cum += weights[k - i];
            var last = frames[(int)Math.Max(0, Math.Min(frames.Count - 1, cum / total * frames.Count - 1))];
            words[k] = (first * Frame, Math.Max(first, last) * Frame + Frame, words[k].Text, 0);
        }
    }
}
