using System.Security.Cryptography;
using System.Text;

namespace SuperMOOO.Workflows.Projects;

/// <summary>
/// Chỉ mục dự án (bảng project): mỗi video nguồn có một thư mục kết quả; S02 ghi phụ đề đã chỉnh vào đó để S01 dùng lại.
/// Không migrate dự án cũ, chỉ index thư mục do app tạo.
/// </summary>
[Service]
public sealed class ProjectIndex(IProjectStore store, ISettingsStore settings)
{
    public const string Localize = "localize";
    public const string Subtitle = "subtitle";
    public const string Reup = "reup";
    public const string Review = "review";
    public const string Youtube = "youtube";
    public const string Talkshow = "talkshow";

    public string OutputRoot()
    {
        var root = settings.Get<PathsSettings>("paths").OutputRoot;
        return string.IsNullOrWhiteSpace(root) ? AppPaths.DefaultOutputRoot : root;
    }

    /// <summary>Thư mục dự án cho một nguồn; nguồn khác đường dẫn nhưng trùng tên thì thêm mã ngắn để không ghi đè nhau.</summary>
    public async Task<string> FolderForAsync(string kind, string source, CancellationToken ct = default)
    {
        var stem = SafeName(Auto.SourceKinds.NameOf(source));
        var folder = Path.Combine(OutputRoot(), char.ToUpperInvariant(kind[0]) + kind[1..], stem);
        if (await store.GetByFolderAsync(folder, ct) is { } existing && SourceOf(existing) is { } other
            && !string.Equals(Path.GetFullPath(other), Path.GetFullPath(source), StringComparison.OrdinalIgnoreCase))
            folder += "_" + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(Path.GetFullPath(source).ToLowerInvariant())))[..6];
        return folder;
    }

    /// <summary>Danh sách dự án còn tồn tại trên đĩa; dự án có thư mục đã bị xoá thì bị loại khỏi chỉ mục. Ổ gốc không sẵn sàng (ổ rời/ổ mạng chưa gắn) thì chỉ ẩn lần này, không xoá bản ghi.</summary>
    public async Task<IReadOnlyList<ProjectRecord>> ScanAsync(string kind, CancellationToken ct = default)
    {
        var projects = await store.ListAsync(kind, ct);
        var states = await Task.Run(() => projects.Select(p =>
            Directory.Exists(p.Folder) ? FolderState.Alive : DriveReady(p.Folder) ? FolderState.Gone : FolderState.Unavailable).ToList(), ct);
        var alive = new List<ProjectRecord>();
        for (var i = 0; i < projects.Count; i++)
        {
            if (states[i] == FolderState.Alive) alive.Add(projects[i]);
            else if (states[i] == FolderState.Gone) await store.DeleteAsync(projects[i].Id, ct);
        }

        return alive;
    }

    private enum FolderState { Alive, Gone, Unavailable }

    private static bool DriveReady(string folder) => Path.GetPathRoot(folder) is { Length: > 0 } root && Directory.Exists(root);

    public async Task<JsonObject> GetStateAsync(string folder, CancellationToken ct = default) =>
        await store.GetByFolderAsync(folder, ct) is { StateJson: { } json } && JsonNode.Parse(json) is JsonObject state ? state : [];

    public async Task SaveAsync(string kind, string name, string folder, Action<JsonObject> update, CancellationToken ct = default)
    {
        var existing = await store.GetByFolderAsync(folder, ct);
        var state = existing?.StateJson is { } json && JsonNode.Parse(json) is JsonObject s ? s : [];
        update(state);
        Directory.CreateDirectory(folder);
        await store.UpsertAsync(new ProjectRecord(existing?.Id ?? Guid.NewGuid().ToString("N"), kind, name, folder, state.ToJsonString(), DateTimeOffset.UtcNow), ct);
    }

    public static string? SourceOf(ProjectRecord p) =>
        p.StateJson is { } json && JsonNode.Parse(json) is JsonObject o ? o["source"]?.GetValue<string>() : null;

    private static string SafeName(string name)
    {
        var invalid = Path.GetInvalidFileNameChars();
        var clean = new string(name.Select(c => invalid.Contains(c) ? '_' : c).ToArray()).Trim().TrimEnd('.');
        return clean.Length == 0 ? "project" : clean.Length > 80 ? clean[..80] : clean;
    }
}
