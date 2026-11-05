using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using SuperMOOO.Infrastructure.Tabular;
using SuperMOOO.Social.Crawlers;

namespace SuperMOOO.Social.Listening;

[Service]
public sealed class MusicChartsService(CrawlHttp http, AppPaths paths)
{
    private readonly SemaphoreSlim _gate = new(1, 1);
    private const int MaxRows = 500;
    private const int MaxSnapshots = 30;
    private const long MaxImportBytes = 2 * 1024 * 1024;
    private const long MaxHistoryBytes = 32 * 1024 * 1024;

    public async Task<MusicChartSnapshot> GetAsync(MusicChartFilter filter, bool refresh, CancellationToken ct)
    {
        ValidateFilter(filter);
        var requestedAt = DateTimeOffset.UtcNow;
        await _gate.WaitAsync(ct);
        try
        {
            var history = await ReadHistoryAsync(filter, ct);
            var cached = history.OrderByDescending(s => s.ChartDate).ThenByDescending(s => s.FetchedAt).FirstOrDefault();
            var live = filter.Platform == "apple" && filter.Period == "current";
            if (cached is not null && (!live || (!refresh && requestedAt - cached.FetchedAt < TimeSpan.FromHours(1)) || cached.FetchedAt >= requestedAt))
                return Compare(cached, history) with { FromCache = true };
            if (!live)
                throw new NotSupportedException("Chưa có bảng đã nhập cho quốc gia/kỳ này. Mở nguồn và nhập CSV có ngày, phạm vi, chỉ số rõ ràng. "
                    + MusicChartsCatalog.Sources.First(s => s.Id == filter.Platform).Hint);
            var snapshot = await FetchAppleAsync(filter, ct);
            await SaveAsync(snapshot, history, ct);
            return Compare(snapshot, history);
        }
        finally { _gate.Release(); }
    }

    public async Task<IReadOnlyList<MusicChartSnapshot>> HistoryAsync(MusicChartFilter filter, CancellationToken ct)
    {
        ValidateFilter(filter);
        await _gate.WaitAsync(ct);
        try
        {
            var history = await ReadHistoryAsync(filter, ct);
            return history.OrderByDescending(s => s.ChartDate).ThenByDescending(s => s.FetchedAt)
                .Select(s => Compare(s, history) with { FromCache = true }).ToList();
        }
        finally { _gate.Release(); }
    }

    public async Task<MusicChartSnapshot> ImportAsync(string file, MusicChartFilter filter, DateOnly chartDate, string sourceUrl, CancellationToken ct)
    {
        ValidateFilter(filter);
        sourceUrl = WebUrl(sourceUrl, required: true);
        if (chartDate > DateOnly.FromDateTime(DateTime.UtcNow.AddDays(1))) throw new ArgumentException("Ngày bảng xếp hạng nằm trong tương lai.");
        var text = await ReadBoundedAsync(file, MaxImportBytes, ct);
        var table = CsvCodec.Read(text);
        var columns = table.Columns.Select(c => c.Trim().ToLowerInvariant()).ToList();
        if (columns.Count == 0 || columns.Distinct().Count() != columns.Count) throw new FormatException("CSV thiếu tiêu đề hoặc có tên cột trùng.");
        var spotify = columns.Contains("track_name") && columns.Contains("artist_names") && columns.Contains("streams");
        if (spotify && filter.Platform != "spotify") throw new FormatException("CSV Spotify chỉ được nhập khi chọn nền tảng Spotify.");
        var rankColumn = columns.Contains("rank") ? "rank" : "position";
        foreach (var required in new[] { rankColumn, spotify ? "track_name" : "title", spotify ? "artist_names" : "artist" })
            if (!columns.Contains(required)) throw new FormatException($"CSV thiếu cột {required}.");
        if (!spotify && !columns.Contains("metric_kind")) throw new FormatException("CSV cần metric_kind: rank, streams, views hoặc videos.");
        var rows = new List<MusicChartRow>();
        var line = 1;
        foreach (var cells in table.Rows)
        {
            ct.ThrowIfCancellationRequested();
            line++;
            if (cells.All(string.IsNullOrWhiteSpace)) continue;
            if (rows.Count >= MaxRows) throw new FormatException($"Chỉ nhận tối đa {MaxRows} bài hát mỗi bảng.");
            string Cell(string name) => columns.IndexOf(name) is var index && index >= 0 ? cells[index].Trim() : "";
            foreach (var (name, expected) in new[] { ("platform", filter.Platform), ("country", filter.Country), ("period", filter.Period), ("chart_date", chartDate.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture)), ("source_url", sourceUrl) })
                if (columns.Contains(name) && !Cell(name).Equals(expected, StringComparison.OrdinalIgnoreCase))
                    throw new FormatException($"Dòng {line}: {name} không khớp phạm vi đang nhập.");
            if (!int.TryParse(Cell(rankColumn), NumberStyles.None, CultureInfo.InvariantCulture, out var rank) || rank <= 0)
                throw new FormatException($"Dòng {line}: thứ hạng phải là số nguyên dương.");
            var title = RequiredText(Cell(spotify ? "track_name" : "title"), "tên bài hát", line);
            var artist = RequiredText(Cell(spotify ? "artist_names" : "artist"), "nghệ sĩ", line);
            var kind = spotify ? "streams" : Cell("metric_kind").ToLowerInvariant();
            if (kind is not ("rank" or "streams" or "views" or "videos")) throw new FormatException($"Dòng {line}: loại chỉ số không hợp lệ.");
            var valueText = Cell(spotify ? "streams" : "metric_value");
            long? value = null;
            if (valueText.Length != 0)
            {
                if (kind == "rank" || !long.TryParse(valueText, NumberStyles.None, CultureInfo.InvariantCulture, out var number) || number < 0)
                    throw new FormatException($"Dòng {line}: chỉ số phải là số nguyên không âm; rank để trống metric_value.");
                value = number;
            }
            var id = Cell(spotify ? "uri" : "id");
            if (id.Length == 0) id = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(title + "\n" + artist)));
            if (id.Length > 500) throw new FormatException($"Dòng {line}: id quá dài.");
            var url = Cell("url");
            if (spotify && url.Length == 0 && id.StartsWith("spotify:track:", StringComparison.Ordinal))
                url = "https://open.spotify.com/track/" + Uri.EscapeDataString(id[14..]);
            var genre = Cell("genre");
            if (genre.Length > 500) throw new FormatException($"Dòng {line}: thể loại quá dài.");
            rows.Add(new(id, rank, title, artist, WebUrl(url), genre, value, kind));
        }
        ValidateRows(rows);
        var source = MusicChartsCatalog.Sources.First(s => s.Id == filter.Platform);
        var snapshot = new MusicChartSnapshot(filter, sourceUrl, source.Name + " · CSV người dùng nhập", chartDate,
            DateTimeOffset.UtcNow, rows.OrderBy(r => r.Rank).ToList(), Imported: true);
        await _gate.WaitAsync(ct);
        try
        {
            var history = await ReadHistoryAsync(filter, ct);
            await SaveAsync(snapshot, history, ct);
            return Compare(snapshot, history);
        }
        finally { _gate.Release(); }
    }

    private async Task<MusicChartSnapshot> FetchAppleAsync(MusicChartFilter filter, CancellationToken ct)
    {
        var url = MusicChartsCatalog.SourceUrl(filter);
        var root = await http.GetJsonAsync("apple", url, timeout: TimeSpan.FromSeconds(25), ct: ct);
        if (root["feed"] is not JsonObject feed || feed["results"] is not JsonArray results
            || !string.Equals((string?)feed["country"], filter.Country, StringComparison.OrdinalIgnoreCase))
            throw new FormatException("Apple Music trả bảng thiếu dữ liệu hoặc không đúng quốc gia đã chọn.");
        var rows = new List<MusicChartRow>();
        foreach (var item in results)
        {
            ct.ThrowIfCancellationRequested();
            if (item is not JsonObject song || (string?)song["kind"] != "songs") throw new FormatException("Apple Music trả nội dung không phải bài hát.");
            var genres = song["genres"] is JsonArray list
                ? string.Join(", ", list.OfType<JsonObject>().Where(g => (string?)g["genreId"] != "34").Select(g => (string?)g["name"]).Where(g => !string.IsNullOrWhiteSpace(g))) : "";
            rows.Add(new(RequiredText((string?)song["id"] ?? "", "id", rows.Count + 1), rows.Count + 1,
                RequiredText((string?)song["name"] ?? "", "tên bài hát", rows.Count + 1),
                RequiredText((string?)song["artistName"] ?? "", "nghệ sĩ", rows.Count + 1),
                WebUrl((string?)song["url"] ?? ""), genres, null, "rank"));
        }
        ValidateRows(rows);
        DateOnly? chartDate = DateTimeOffset.TryParse((string?)feed["updated"], CultureInfo.InvariantCulture, DateTimeStyles.AllowWhiteSpaces, out var updated)
            ? DateOnly.FromDateTime(updated.UtcDateTime) : null;
        return new(filter, url, "Apple Music · Most Played", chartDate, DateTimeOffset.UtcNow, rows);
    }

    private static MusicChartSnapshot Compare(MusicChartSnapshot current, IReadOnlyList<MusicChartSnapshot> history)
    {
        var metrics = current.Rows.Select(r => r.MetricKind).Distinct().Order().ToArray();
        var previous = current.ChartDate is null ? null : history
            .Where(s => s.Filter == current.Filter && s.ChartDate < current.ChartDate && s.Imported == current.Imported
                && s.SourceUrl == current.SourceUrl && s.Rows.Select(r => r.MetricKind).Distinct().Order().SequenceEqual(metrics))
            .OrderByDescending(s => s.ChartDate).ThenByDescending(s => s.FetchedAt).FirstOrDefault();
        var ranks = previous?.Rows.ToDictionary(r => r.Id, r => r.Rank);
        return current with
        {
            ComparedAt = previous?.ChartDate,
            Rows = current.Rows.Select(r => r with { PreviousRank = ranks is not null && ranks.TryGetValue(r.Id, out var rank) ? rank : null }).ToList()
        };
    }

    private async Task<List<MusicChartSnapshot>> ReadHistoryAsync(MusicChartFilter filter, CancellationToken ct)
    {
        var file = HistoryPath(filter);
        if (!File.Exists(file)) return [];
        var text = await ReadBoundedAsync(file, MaxHistoryBytes, ct);
        var history = JsonSerializer.Deserialize<List<MusicChartSnapshot>>(text) ?? throw new FormatException("Lịch sử bảng nhạc bị hỏng.");
        if (history.Count > MaxSnapshots) throw new FormatException("Lịch sử bảng nhạc vượt giới hạn.");
        foreach (var snapshot in history)
        {
            if (snapshot.Filter != filter) throw new FormatException("Lịch sử bảng nhạc không đúng phạm vi.");
            ValidateRows(snapshot.Rows);
        }
        return history;
    }

    private async Task SaveAsync(MusicChartSnapshot snapshot, List<MusicChartSnapshot> history, CancellationToken ct)
    {
        // Một bản/ngày/nguồn; lần lấy lại cùng ngày không tạo tăng giảm giả.
        var saved = history.Where(s => !(s.ChartDate == snapshot.ChartDate && s.SourceUrl == snapshot.SourceUrl && s.Imported == snapshot.Imported))
            .Append(snapshot with { FromCache = false, ComparedAt = null, Rows = snapshot.Rows.Select(r => r with { PreviousRank = null }).ToList() })
            .OrderByDescending(s => s.ChartDate).ThenByDescending(s => s.FetchedAt).Take(MaxSnapshots).ToList();
        var text = JsonSerializer.Serialize(saved);
        if (Encoding.UTF8.GetByteCount(text) > MaxHistoryBytes) throw new IOException("Lịch sử bảng nhạc vượt giới hạn 32 MB.");
        var path = HistoryPath(snapshot.Filter);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        var temp = path + ".tmp";
        await File.WriteAllTextAsync(temp, text, Encoding.UTF8, ct);
        ct.ThrowIfCancellationRequested();
        File.Move(temp, path, overwrite: true);
    }

    private string HistoryPath(MusicChartFilter filter) => Path.Combine(paths.CacheDir("music-charts"), $"{filter.Platform}_{filter.Country}_{filter.Period}.json");

    private static void ValidateFilter(MusicChartFilter filter)
    {
        if (!MusicChartsCatalog.Sources.Any(s => s.Id == filter.Platform)
            || !MusicChartsCatalog.Countries.Any(c => c.Value == filter.Country)
            || !MusicChartsCatalog.Periods.Any(p => p.Value == filter.Period))
            throw new ArgumentException("Nền tảng, quốc gia hoặc kỳ thống kê không hợp lệ.");
    }

    private static void ValidateRows(IReadOnlyList<MusicChartRow> rows)
    {
        if (rows.Count is 0 or > MaxRows) throw new FormatException($"Bảng cần từ 1 đến {MaxRows} bài hát.");
        if (rows.Select(r => r.Id).Distinct().Count() != rows.Count || rows.Select(r => r.Rank).Distinct().Count() != rows.Count)
            throw new FormatException("Bảng có id bài hát hoặc thứ hạng trùng; không thể so sánh lịch sử chính xác.");
        if (rows.Select(r => r.MetricKind).Distinct().Count() != 1)
            throw new FormatException("Mỗi bảng chỉ được dùng một loại chỉ số; không trộn lượt nghe, lượt xem và số video.");
        foreach (var row in rows)
        {
            if (row.Rank <= 0 || string.IsNullOrWhiteSpace(row.Id) || string.IsNullOrWhiteSpace(row.Title) || string.IsNullOrWhiteSpace(row.Artist)
                || row.MetricKind is not ("rank" or "streams" or "views" or "videos") || row.MetricValue < 0 || (row.MetricKind == "rank" && row.MetricValue is not null))
                throw new FormatException("Bảng chứa bài hát hoặc chỉ số không hợp lệ.");
            WebUrl(row.Url);
        }
    }

    private static string RequiredText(string value, string name, int line)
    {
        value = value.Trim();
        if (value.Length is 0 or > 500) throw new FormatException($"Dòng {line}: {name} cần từ 1 đến 500 ký tự.");
        return value;
    }

    private static string WebUrl(string value, bool required = false)
    {
        value = value.Trim();
        if (value.Length == 0 && !required) return "";
        if (value.Length > 2048 || !Uri.TryCreate(value, UriKind.Absolute, out var uri) || uri.Scheme is not ("https" or "http") || uri.UserInfo.Length != 0)
            throw new FormatException("Đường dẫn nguồn/bài hát phải là URL HTTP hoặc HTTPS hợp lệ, không chứa thông tin đăng nhập.");
        return value;
    }

    private static async Task<string> ReadBoundedAsync(string file, long limit, CancellationToken ct)
    {
        await using var stream = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.Read, 4096, useAsync: true);
        if (stream.Length > limit) throw new IOException($"File vượt giới hạn {limit / (1024 * 1024)} MB.");
        using var reader = new StreamReader(stream, Encoding.UTF8, detectEncodingFromByteOrderMarks: true);
        return await reader.ReadToEndAsync(ct);
    }
}
