using System.Security.Cryptography;
using System.Text;

namespace SuperMOOO.Workflows.Music;

internal static class MusicProjectStore
{
    internal static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web) { WriteIndented = true };

    internal static async Task<MusicProject> LoadAsync(string path, CancellationToken ct)
    {
        var file = new FileInfo(path);
        if (!file.Exists) throw new FileNotFoundException("Không tìm thấy dự án nhạc.", path);
        if (file.Length > 16 * 1024 * 1024) throw new InvalidDataException("File dự án nhạc quá lớn (tối đa 16 MB).");
        await using var stream = File.OpenRead(path);
        MusicProject project;
        try
        {
            project = await JsonSerializer.DeserializeAsync<MusicProject>(stream, Json, ct)
                ?? throw new InvalidDataException("Dự án nhạc trống.");
        }
        catch (JsonException e) { throw new InvalidDataException("File dự án nhạc không phải JSON hợp lệ.", e); }
        Validate(project);
        return project;
    }

    internal static async Task SaveAsync(MusicProject project, string path, CancellationToken ct)
    {
        Validate(project);
        path = Path.GetFullPath(path);
        if (!path.EndsWith(".json", StringComparison.OrdinalIgnoreCase)) throw new ArgumentException("Dự án nhạc phải dùng đuôi .json.");
        if (File.Exists(path) && (await LoadAsync(path, ct)).Id != project.Id)
            throw new IOException("File đích thuộc dự án khác. Hãy chọn tên file mới.");
        project.UpdatedAt = DateTimeOffset.UtcNow;
        await WriteJsonAsync(path, project, ct);
    }

    internal static void Validate(MusicProject project)
    {
        if (project.Version != 1 || !Guid.TryParseExact(project.Id, "N", out _))
            throw new InvalidDataException("Phiên bản hoặc mã dự án nhạc không hợp lệ.");
        if (project.Tracks is null || project.Tracks.Count > 100 || project.Render is null || project.Chapters is null)
            throw new InvalidDataException("Dự án nhạc cần danh sách tối đa 100 bài và cấu hình dựng hợp lệ.");
        if (project.Tracks.Any(t => t is null || !Guid.TryParseExact(t.Id, "N", out _) || string.IsNullOrWhiteSpace(t.Title)
            || !double.IsFinite(t.RequestedDurationSeconds) || t.RequestedDurationSeconds is < 1 or > 3600))
            throw new InvalidDataException("Bài nhạc cần mã, tên và thời lượng yêu cầu từ 1 đến 3600 giây.");
        if (project.Tracks.Select(t => t.Id).Distinct(StringComparer.Ordinal).Count() != project.Tracks.Count)
            throw new InvalidDataException("Mã bài nhạc bị trùng.");
        if (project.Render.Height is not (720 or 1080) || !double.IsFinite(project.Render.CrossfadeSeconds)
            || project.Render.CrossfadeSeconds is < 0 or > 30 || !double.IsFinite(project.Render.TargetLufs)
            || project.Render.TargetLufs is < -30 or > -9)
            throw new InvalidDataException("Dựng nhạc: độ cao 720/1080, crossfade 0–30 giây, âm lượng -30 đến -9 LUFS.");
    }

    internal static string Assets(string path, MusicProject project)
    {
        var result = Path.Combine(Path.GetDirectoryName(Path.GetFullPath(path))!, Path.GetFileNameWithoutExtension(path) + ".assets", project.Id);
        Directory.CreateDirectory(result);
        return result;
    }

    internal static async Task WriteJsonAsync<T>(string path, T value, CancellationToken ct)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(path))!);
        var temporary = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        await using (var stream = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None, 65536, true))
        {
            await JsonSerializer.SerializeAsync(stream, value, Json, ct);
            await stream.FlushAsync(ct);
        }
        ct.ThrowIfCancellationRequested();
        File.Move(temporary, path, true);
    }

    internal static async Task<string> FileHashAsync(string path, CancellationToken ct)
    {
        await using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 131072, FileOptions.Asynchronous | FileOptions.SequentialScan);
        return Convert.ToHexStringLower(await SHA256.HashDataAsync(stream, ct));
    }

    internal static string Hash<T>(T value) => Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(JsonSerializer.Serialize(value, Json))));

    internal static string RenderFingerprint(MusicProject project) => Hash(new
    {
        project.Title, project.Description, project.Render,
        Tracks = project.Tracks.Select(track => new
        {
            track.Id, track.Title,
            Audio = AssetStamp(track.AudioPath),
            Image = project.Render.AudioOnly ? null : AssetStamp(track.ImagePath)
        }).ToArray()
    });

    private static object? AssetStamp(string? path)
    {
        if (string.IsNullOrWhiteSpace(path)) return null;
        var file = new FileInfo(path);
        return new { Path = file.FullName, file.Exists, Length = file.Exists ? file.Length : 0,
            Modified = file.Exists ? file.LastWriteTimeUtc.Ticks : 0 };
    }

    internal static async Task<string> CopyAssetAsync(string source, string directory, CancellationToken ct)
    {
        Directory.CreateDirectory(directory);
        var hash = await FileHashAsync(source, ct);
        var output = Path.Combine(directory, hash + Path.GetExtension(source).ToLowerInvariant());
        if (File.Exists(output)) return output;
        var temporary = output + "." + Guid.NewGuid().ToString("N") + ".tmp";
        await using (var input = File.OpenRead(source))
        await using (var target = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None, 131072, true))
            await input.CopyToAsync(target, ct);
        ct.ThrowIfCancellationRequested();
        File.Move(temporary, output, true);
        return output;
    }
}
