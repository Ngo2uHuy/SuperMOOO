using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.RegularExpressions;
using Dapper;
using Microsoft.Data.Sqlite;

namespace SuperMOOO.Infrastructure.Operations;

public sealed record WorkspaceRelocationResult(bool Applied, string Message, string OldDataRoot, string NewDataRoot);

/// <summary>
/// Áp kế hoạch chuyển sang thư mục làm việc: chạy đầu AppHost.Build, trước khi mở DB và trước khi app bật server AI/worker/llama/TTS,
/// nên không file nào của app đang bị dùng. Thứ tự: chép/đổi tên từng mục → kiểm tra số file + dung lượng → sửa đường dẫn tuyệt đối
/// trong DB và pyvenv.cfg → ghi con trỏ → mới xoá bản cũ. Lỗi trước khi ghi con trỏ thì hoàn tác đổi tên, DB về bản trước, con trỏ giữ nguyên.
/// </summary>
public static class WorkspaceRelocation
{
    private const string PartialSuffix = ".relocating";

    public static WorkspaceRelocationResult? TryApplyPending(IProgress<(double Fraction, string Text)>? progress)
    {
        if (WorkspaceLocation.ReadPlan() is not { Root.Length: > 0 } plan) return null;
        Directory.CreateDirectory(WorkspaceLocation.Directory);
        using var log = new StreamWriter(WorkspaceLocation.LogFile, append: true, Encoding.UTF8) { AutoFlush = true };
        void Log(string line) => log.WriteLine($"{DateTime.Now:yyyy-MM-dd HH:mm:ss} {line}");
        Log($"Bắt đầu chuyển sang {plan.Root} ({plan.Moves.Count} mục).");

        WorkspaceRelocationResult result;
        // Biên khởi động: lỗi bất ngờ không được làm app không mở được.
        try { result = Apply(plan, progress, Log); }
        catch (Exception e)
        {
            Log("Lỗi: " + e);
            result = new(false, "Chưa chuyển dữ liệu, app dùng tiếp vị trí cũ: " + e.Message, plan.OldDataRoot, plan.OldDataRoot);
        }
        Log(result.Message);
        // Thành công hay lỗi đều bỏ kế hoạch: lỗi lặp lại mỗi lần mở app sẽ chặn người dùng; họ hẹn lại từ Cài đặt.
        try { WorkspaceLocation.DeletePlan(); } catch (IOException e) { Log("Không xoá được kế hoạch: " + e.Message); }
        try { File.WriteAllText(WorkspaceLocation.LastResultFile, $"{DateTime.Now:yyyy-MM-dd HH:mm} {result.Message}"); } catch (IOException) { }
        return result;
    }

    public static WorkspaceRelocationResult Apply(WorkspaceRelocationPlan plan, IProgress<(double Fraction, string Text)>? progress, Action<string> log)
    {
        WorkspaceRelocationResult Fail(string message) => new(false, "Chưa chuyển dữ liệu, app dùng tiếp vị trí cũ: " + message, plan.OldDataRoot, plan.OldDataRoot);

        if (!Path.IsPathFullyQualified(plan.Root)) return Fail("thư mục làm việc không hợp lệ.");
        var moves = plan.Moves.Where(m => Directory.Exists(m.Source)).ToList();
        if (BlockingProcess(moves) is { } busy) return Fail($"còn tiến trình {busy} chạy từ thư mục cũ. Đóng nó rồi mở lại app.");

        progress?.Report((-1, "Đang đo dữ liệu cần chuyển…"));
        var managed = AppPaths.WorkspaceFolders.Select(f => Path.Combine(plan.Root, f)).ToList();
        var items = moves.SelectMany(m => Items(m, plan.Root, managed).Select(i => (Move: m, Source: i, Target: Path.Combine(m.Target, Path.GetFileName(i))))).ToList();
        var needed = items.Where(i => !CanRename(i.Move, i.Source, i.Target)).Sum(i => Measure(i.Source).Bytes);
        Directory.CreateDirectory(plan.Root);
        var free = new DriveInfo(Path.GetPathRoot(plan.Root)!).AvailableFreeSpace;
        if (needed > free - 512L * 1024 * 1024)
            return Fail($"ổ đích còn trống {Gb(free)}, cần {Gb(needed)}.");

        var renamed = new List<(string From, string To)>();
        var pairs = new List<(string Old, string New)>();
        var toDelete = new List<string>();
        string? dbBackup = null;
        var database = Path.Combine(plan.NewDataRoot, "aivs.db");
        long done = 0;
        try
        {
            foreach (var (move, source, target) in items)
            {
                Directory.CreateDirectory(move.Target);
                if (CanRename(move, source, target))
                {
                    try
                    {
                        if (Directory.Exists(source)) Directory.Move(source, target); else File.Move(source, target);
                        renamed.Add((source, target));
                        pairs.Add((source, target));
                        log($"Đổi chỗ {source} → {target}");
                        continue;
                    }
                    // File còn bị khoá: chép như khác ổ.
                    catch (Exception e) when (e is IOException or UnauthorizedAccessException) { log($"Không đổi chỗ được {source} ({e.Message}), chép."); }
                }

                progress?.Report((needed > 0 ? (double)done / needed : -1, $"Đang chép {source}"));
                done += CopyTree(source, target, bytes =>
                {
                    progress?.Report((needed > 0 ? Math.Min(1, (double)(done + bytes) / needed) : -1, $"Đang chép {source}"));
                });
                var (srcFiles, srcBytes) = Measure(source);
                var (dstFiles, dstBytes) = MeasureMatching(source, target);
                if (srcFiles != dstFiles || srcBytes != dstBytes)
                    throw new IOException($"Kiểm tra sau khi chép {source} lệch: nguồn {srcFiles} file/{srcBytes} byte, đích {dstFiles} file/{dstBytes} byte.");
                pairs.Add((source, target));
                if (move.DeleteSource) toDelete.Add(source);
                log($"Đã chép {source} → {target} ({srcFiles} file, {Gb(srcBytes)})");
            }

            progress?.Report((-1, "Đang cập nhật đường dẫn trong dữ liệu…"));
            foreach (var cfg in new[] { Path.Combine(plan.Keep.GetValueOrDefault(WorkspaceLocation.Worker) ?? Path.Combine(plan.Root, AppPaths.WorkerFolder), "venv", "pyvenv.cfg"),
                         Path.Combine(plan.NewDataRoot, "lipsync", "musetalk", "venv", "pyvenv.cfg") })
                if (File.Exists(cfg) && RewritePaths(File.ReadAllText(cfg), pairs) is var text && text != File.ReadAllText(cfg))
                {
                    File.WriteAllText(cfg, text);
                    log($"Sửa {cfg}");
                }
            foreach (var move in moves.Where(m => m.Group is WorkspaceLocation.Data or WorkspaceLocation.Worker))
                RemoveStaleLinks(move.Target, moves.Select(m => m.Source).ToList(), log);

            if (File.Exists(database))
            {
                dbBackup = database + ".before-relocate";
                CheckpointAndBackup(database, dbBackup);
                var changed = RewriteDatabase(database, pairs);
                log($"Đã sửa {changed} giá trị đường dẫn trong {database}");
            }

            WorkspaceLocation.WritePointer(new WorkspacePointer { Root = plan.Root, Keep = plan.Keep });
            WorkspaceLocation.WriteMarker(plan.Root);
        }
        catch (Exception e)
        {
            log("Lỗi: " + e);
            try
            {
                if (dbBackup is not null && File.Exists(dbBackup)) File.Copy(dbBackup, database, overwrite: true);
                foreach (var (from, to) in Enumerable.Reverse(renamed))
                    if (Directory.Exists(to)) Directory.Move(to, from); else File.Move(to, from);
            }
            catch (Exception revert) when (revert is IOException or UnauthorizedAccessException)
            {
                log("Hoàn tác lỗi: " + revert);
                return Fail($"{e.Message} — hoàn tác cũng lỗi ({revert.Message}), xem {WorkspaceLocation.LogFile}.");
            }
            // Bản đã chép sang chỗ mới (nếu có) giữ lại: lần thử sau bỏ qua file trùng nên nhanh hơn.
            return Fail(e.Message);
        }

        if (dbBackup is not null) TryDelete(dbBackup, log);
        foreach (var path in toDelete)
        {
            progress?.Report((-1, $"Đang xoá bản cũ {path}"));
            TryDelete(path, log);
        }
        foreach (var move in moves.Where(m => m.DeleteSource && m.Group != WorkspaceLocation.Tools))
            try { if (Directory.Exists(move.Source) && !Directory.EnumerateFileSystemEntries(move.Source).Any()) Directory.Delete(move.Source); }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        return new(true, $"Đã chuyển dữ liệu sang {plan.Root} ({items.Count} mục). Nhật ký: {WorkspaceLocation.LogFile}", plan.OldDataRoot, plan.NewDataRoot);
    }

    /// <summary>Mục con được chuyển: bỏ Exclude, link, và mọi mục trùng/chứa thư mục làm việc (thư mục cũ = thư mục làm việc vẫn chuyển được file lẻ vào ThanhPham).</summary>
    private static IEnumerable<string> Items(WorkspaceMove move, string root, IReadOnlyList<string> managed)
    {
        foreach (var entry in Directory.EnumerateFileSystemEntries(move.Source).Order(StringComparer.OrdinalIgnoreCase))
        {
            if (File.GetAttributes(entry).HasFlag(FileAttributes.ReparsePoint)) continue;
            if (move.Exclude.Any(e => WorkspaceLocation.IsSameOrInside(e, entry))) continue;
            if (WorkspaceLocation.IsSameOrInside(root, entry) || WorkspaceLocation.IsSameOrInside(move.Target, entry)) continue;
            if (managed.Any(m => WorkspaceLocation.IsSameOrInside(entry, m))) continue;
            if (string.Equals(Path.GetFileName(entry), WorkspaceLocation.MarkerFile, StringComparison.OrdinalIgnoreCase)) continue;
            yield return entry;
        }
    }

    private static bool CanRename(WorkspaceMove move, string source, string target) =>
        move.DeleteSource && !File.Exists(target) && !Directory.Exists(target)
        && string.Equals(Path.GetPathRoot(Path.GetFullPath(source)), Path.GetPathRoot(Path.GetFullPath(target)), StringComparison.OrdinalIgnoreCase);

    private static string? BlockingProcess(IReadOnlyList<WorkspaceMove> moves)
    {
        var self = Environment.ProcessId;
        foreach (var process in Process.GetProcesses())
            using (process)
            {
                if (process.Id == self) continue;
                string? exe;
                try { exe = process.MainModule?.FileName; }
                catch (Exception e) when (e is Win32Exception or InvalidOperationException or NotSupportedException) { continue; }
                if (exe is not null && moves.Any(m => WorkspaceLocation.IsSameOrInside(exe, m.Source)))
                    return $"{Path.GetFileName(exe)} (PID {process.Id})";
            }
        return null;
    }

    /// <returns>Số byte đã chép (file trùng bỏ qua không tính).</returns>
    private static long CopyTree(string source, string target, Action<long> progress)
    {
        long copied = 0;
        if (File.Exists(source)) return CopyFile(source, target);
        Directory.CreateDirectory(target);
        foreach (var file in EnumerateFiles(source))
        {
            copied += CopyFile(file, Path.Combine(target, Path.GetRelativePath(source, file)));
            progress(copied);
        }
        return copied;
    }

    private static long CopyFile(string source, string target)
    {
        var info = new FileInfo(source);
        var existing = new FileInfo(target);
        if (existing.Exists)
        {
            // Bản chép từ lần thử trước (File.Copy giữ giờ sửa): bỏ qua. File khác cùng tên thì dừng, không ghi đè dữ liệu ở đích.
            if (existing.Length == info.Length && existing.LastWriteTimeUtc == info.LastWriteTimeUtc) return 0;
            throw new IOException($"Đích đã có file khác cùng tên: {target}");
        }
        Directory.CreateDirectory(Path.GetDirectoryName(target)!);
        File.Copy(source, target + PartialSuffix, overwrite: true);
        File.Move(target + PartialSuffix, target);
        return info.Length;
    }

    /// <summary>Duyệt file không đi theo junction/symlink (link MuseTalk → weights sẽ được app tạo lại).</summary>
    private static IEnumerable<string> EnumerateFiles(string root)
    {
        var stack = new Stack<string>([root]);
        while (stack.Count > 0)
        {
            var dir = stack.Pop();
            foreach (var entry in Directory.EnumerateFileSystemEntries(dir))
            {
                var attributes = File.GetAttributes(entry);
                if (attributes.HasFlag(FileAttributes.ReparsePoint)) continue;
                if (attributes.HasFlag(FileAttributes.Directory)) stack.Push(entry);
                else if (!entry.EndsWith(PartialSuffix, StringComparison.OrdinalIgnoreCase)) yield return entry;
            }
        }
    }

    private static (int Files, long Bytes) Measure(string path)
    {
        if (File.Exists(path)) return (1, new FileInfo(path).Length);
        var (files, bytes) = (0, 0L);
        foreach (var file in EnumerateFiles(path)) { files++; bytes += new FileInfo(file).Length; }
        return (files, bytes);
    }

    private static (int Files, long Bytes) MeasureMatching(string source, string target)
    {
        if (File.Exists(source)) return File.Exists(target) ? (1, new FileInfo(target).Length) : (0, 0);
        var (files, bytes) = (0, 0L);
        foreach (var file in EnumerateFiles(source))
        {
            var copy = new FileInfo(Path.Combine(target, Path.GetRelativePath(source, file)));
            if (!copy.Exists) continue;
            files++;
            bytes += copy.Length;
        }
        return (files, bytes);
    }

    /// <summary>Junction trỏ về chỗ cũ (vd. MuseTalk src\models → Models\musetalk) bị gỡ; app tạo lại khi cần.</summary>
    private static void RemoveStaleLinks(string root, IReadOnlyList<string> oldRoots, Action<string> log)
    {
        if (!Directory.Exists(root)) return;
        var stack = new Stack<DirectoryInfo>([new DirectoryInfo(root)]);
        while (stack.Count > 0)
            foreach (var dir in stack.Pop().EnumerateDirectories())
            {
                if (!dir.Attributes.HasFlag(FileAttributes.ReparsePoint)) { stack.Push(dir); continue; }
                if (dir.LinkTarget is { } link && (!Directory.Exists(link) || oldRoots.Any(o => WorkspaceLocation.IsSameOrInside(link, o))))
                {
                    dir.Delete();
                    log($"Gỡ liên kết cũ {dir.FullName} → {link}");
                }
            }
    }

    private static void CheckpointAndBackup(string database, string backup)
    {
        using (var db = Open(database)) db.Execute("PRAGMA wal_checkpoint(TRUNCATE)");
        File.Copy(database, backup, overwrite: true);
    }

    private static SqliteConnection Open(string database)
    {
        var db = new SqliteConnection(new SqliteConnectionStringBuilder { DataSource = database, Mode = SqliteOpenMode.ReadWrite, Pooling = false }.ToString());
        db.Open();
        return db;
    }

    /// <summary>Đường dẫn tuyệt đối nằm rải rác trong DB (giọng clone, file đã xuất, setting JSON): thay tiền tố cũ bằng mới ở mọi cột chữ, trong một transaction.</summary>
    public static int RewriteDatabase(string database, IReadOnlyList<(string Old, string New)> pairs)
    {
        if (pairs.Count == 0) return 0;
        using var db = Open(database);
        using var tx = db.BeginTransaction();
        var needles = pairs.SelectMany(p => new[] { p.Old.ToLowerInvariant(), p.Old.Replace(@"\", @"\\").ToLowerInvariant() }).Distinct().ToList();
        var parameters = new DynamicParameters();
        for (var i = 0; i < needles.Count; i++) parameters.Add("n" + i, needles[i]);
        var changed = 0;
        var tables = db.Query<string>("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND sql NOT LIKE 'CREATE VIRTUAL%' AND sql NOT LIKE '%WITHOUT ROWID%'", transaction: tx).ToList();
        foreach (var table in tables)
            foreach (var column in db.Query<string>("SELECT name FROM pragma_table_info(@table)", new { table }, tx).ToList())
            {
                var (t, c) = (Quote(table), Quote(column));
                var filter = string.Join(" OR ", needles.Select((_, i) => $"instr(lower({c}), @n{i}) > 0"));
                var rows = db.Query<(long RowId, string Value)>($"SELECT rowid, {c} FROM {t} WHERE typeof({c}) = 'text' AND ({filter})", parameters, tx).ToList();
                foreach (var (rowId, value) in rows)
                {
                    var updated = RewritePaths(value, pairs);
                    if (updated == value) continue;
                    db.Execute($"UPDATE {t} SET {c} = @updated WHERE rowid = @rowId", new { updated, rowId }, tx);
                    changed++;
                }
            }
        tx.Commit();
        return changed;
    }

    private static string Quote(string identifier) => "\"" + identifier.Replace("\"", "\"\"") + "\"";

    /// <summary>Thay mỗi vị trí một lần (không thay chồng); tiền tố phải kết thúc ở ranh giới đường dẫn. Xử lý cả dạng thô và dạng escape trong JSON.</summary>
    public static string RewritePaths(string text, IReadOnlyList<(string Old, string New)> pairs)
    {
        if (pairs.Count == 0) return text;
        var raw = pairs.GroupBy(p => p.Old, StringComparer.OrdinalIgnoreCase).ToDictionary(g => g.Key, g => g.First().New, StringComparer.OrdinalIgnoreCase);
        var json = raw.ToDictionary(p => p.Key.Replace(@"\", @"\\"), p => p.Value.Replace(@"\", @"\\"), StringComparer.OrdinalIgnoreCase);
        text = Replace(text, raw, @"(?=[\\/""'\r\n|;,]|$)");
        return Replace(text, json, @"(?=\\\\|[/""'\r\n|;,]|$)");
    }

    private static string Replace(string text, Dictionary<string, string> map, string boundary)
    {
        var alternation = string.Join("|", map.Keys.OrderByDescending(k => k.Length).Select(Regex.Escape));
        return Regex.Replace(text, $"(?:{alternation}){boundary}", m => map[m.Value], RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
    }

    private static void TryDelete(string path, Action<string> log)
    {
        try
        {
            if (Directory.Exists(path)) Directory.Delete(path, recursive: true);
            else if (File.Exists(path)) File.Delete(path);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            log($"Không xoá được bản cũ {path}: {e.Message} (dữ liệu đã nằm ở chỗ mới, xoá tay được).");
        }
    }

    private static string Gb(long bytes) => (bytes / 1024d / 1024 / 1024).ToString("0.0", CultureInfo.InvariantCulture) + " GB";
}
