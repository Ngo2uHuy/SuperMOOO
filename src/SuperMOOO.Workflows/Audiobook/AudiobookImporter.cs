using System.IO.Compression;
using System.Net;
using System.Text.RegularExpressions;
using System.Xml;
using System.Xml.Linq;

namespace SuperMOOO.Workflows.Audiobook;

/// <summary>Đọc file nguồn thành chương: audio/video giữ đường dẫn, .txt một chương, .epub mỗi trang nội dung trong spine một chương.</summary>
public static partial class AudiobookImporter
{
    public static readonly string[] MediaExtensions = [".wav", ".mp3", ".flac", ".m4a", ".m4b", ".ogg", ".opus", ".aac", ".wma", ".mp4", ".mkv", ".mov", ".webm", ".avi"];
    public static readonly string[] TextExtensions = [".txt", ".epub"];
    private const long MaxTextBytes = 32 * 1024 * 1024;
    // Trang bìa, mục lục, lời cảm ơn ngắn trong epub không đáng thành một chương đọc riêng.
    private const int MinEpubChars = 200;

    public static bool IsSupported(string path) =>
        MediaExtensions.Concat(TextExtensions).Contains(Path.GetExtension(path), StringComparer.OrdinalIgnoreCase);

    public static async Task<List<AudiobookChapter>> ImportAsync(IEnumerable<string> files, CancellationToken ct)
    {
        var result = new List<AudiobookChapter>();
        foreach (var file in files.Where(IsSupported).OrderBy(f => Path.GetFileName(f), Comparer<string>.Create(NaturalCompare)))
        {
            ct.ThrowIfCancellationRequested();
            var info = new FileInfo(file);
            if (!info.Exists) throw new FileNotFoundException("Không tìm thấy file.", file);
            var title = TitleFromName(file);
            switch (info.Extension.ToLowerInvariant())
            {
                case ".txt":
                    if (info.Length > MaxTextBytes) throw new InvalidDataException($"File văn bản quá lớn (tối đa 32 MB): {info.Name}");
                    var text = NormalizeText(await File.ReadAllTextAsync(file, ct));
                    if (text.Length == 0) throw new InvalidDataException($"File văn bản trống: {info.Name}");
                    result.Add(new AudiobookChapter { Title = title, SourcePath = info.FullName, IsText = true, SourceText = text, Text = text });
                    break;
                case ".epub":
                    var chapters = ReadEpub(info.FullName, ct);
                    if (chapters.Count == 0) throw new InvalidDataException($"Không đọc được nội dung chương nào trong {info.Name}.");
                    result.AddRange(chapters.Select(c => new AudiobookChapter
                        { Title = c.Title, SourcePath = info.FullName, IsText = true, SourceText = c.Text, Text = c.Text }));
                    break;
                default:
                    result.Add(new AudiobookChapter { Title = title, SourcePath = info.FullName });
                    break;
            }
        }
        return result;
    }

    /// <summary>"Chương 2" đứng trước "Chương 10": so từng cụm số theo giá trị.</summary>
    public static int NaturalCompare(string? a, string? b)
    {
        a ??= ""; b ??= "";
        int i = 0, j = 0;
        while (i < a.Length && j < b.Length)
        {
            if (char.IsAsciiDigit(a[i]) && char.IsAsciiDigit(b[j]))
            {
                int si = i, sj = j;
                while (i < a.Length && char.IsAsciiDigit(a[i])) i++;
                while (j < b.Length && char.IsAsciiDigit(b[j])) j++;
                var na = a[si..i].TrimStart('0'); var nb = b[sj..j].TrimStart('0');
                var c = na.Length.CompareTo(nb.Length);
                if (c == 0) c = string.CompareOrdinal(na, nb);
                if (c != 0) return c;
                continue;
            }
            var d = string.Compare(a, i, b, j, 1, StringComparison.CurrentCultureIgnoreCase);
            if (d != 0) return d;
            i++; j++;
        }
        return (a.Length - i).CompareTo(b.Length - j);
    }

    private static string TitleFromName(string file)
    {
        var name = Path.GetFileNameWithoutExtension(file).Replace('_', ' ').Trim();
        return name.Length == 0 ? "Chương" : name;
    }

    /// <summary>Văn bản có dòng trống giữa các đoạn thì nối các dòng bị ngắt cứng trong đoạn; không có thì mỗi dòng là một đoạn.</summary>
    public static string NormalizeText(string text)
    {
        text = text.Replace("\r\n", "\n").Replace('\r', '\n').Trim();
        if (!BlankLine().IsMatch(text))
            return string.Join("\n\n", text.Split('\n').Select(l => Spaces().Replace(l, " ").Trim()).Where(l => l.Length > 0));
        return string.Join("\n\n", BlankLine().Split(text)
            .Select(p => Spaces().Replace(p.Replace('\n', ' '), " ").Trim()).Where(p => p.Length > 0));
    }

    private static List<(string Title, string Text)> ReadEpub(string path, CancellationToken ct)
    {
        using var zip = ZipFile.OpenRead(path);
        var container = Xml(zip, "META-INF/container.xml");
        var opfPath = container.Descendants().FirstOrDefault(e => e.Name.LocalName == "rootfile")?.Attribute("full-path")?.Value
            ?? throw new InvalidDataException("Epub thiếu khai báo rootfile.");
        var opf = Xml(zip, opfPath);
        var baseDir = opfPath.Contains('/') ? opfPath[..(opfPath.LastIndexOf('/') + 1)] : "";
        var manifest = opf.Descendants().Where(e => e.Name.LocalName == "item")
            .Select(e => (Id: e.Attribute("id")?.Value, Href: e.Attribute("href")?.Value))
            .Where(x => x.Id is not null && x.Href is not null)
            .GroupBy(x => x.Id!).ToDictionary(g => g.Key, g => g.First().Href!);
        var result = new List<(string, string)>();
        foreach (var idref in opf.Descendants().Where(e => e.Name.LocalName == "itemref").Select(e => e.Attribute("idref")?.Value))
        {
            ct.ThrowIfCancellationRequested();
            if (idref is null || !manifest.TryGetValue(idref, out var href)) continue;
            var html = ReadEntry(zip, Resolve(baseDir, href));
            if (html is null) continue;
            var text = HtmlToText(html);
            if (text.Length < MinEpubChars) continue;
            var title = Clean(Heading().Match(html) is { Success: true } h ? h.Groups[1].Value
                : TitleTag().Match(html) is { Success: true } t ? t.Groups[1].Value : "");
            result.Add((title.Length is > 0 and <= 200 ? title : $"Chương {result.Count + 1}", text));
            if (result.Count >= 500) break;
        }
        return result;
    }

    private static XDocument Xml(ZipArchive zip, string name)
    {
        var text = ReadEntry(zip, name) ?? throw new InvalidDataException($"Epub thiếu {name}.");
        using var reader = XmlReader.Create(new StringReader(text), new XmlReaderSettings { DtdProcessing = DtdProcessing.Ignore, XmlResolver = null });
        return XDocument.Load(reader);
    }

    private static string? ReadEntry(ZipArchive zip, string name)
    {
        var entry = zip.GetEntry(name) ?? zip.Entries.FirstOrDefault(e => e.FullName.Equals(name, StringComparison.OrdinalIgnoreCase));
        if (entry is null) return null;
        if (entry.Length > MaxTextBytes) throw new InvalidDataException($"Trang {name} trong epub quá lớn.");
        using var reader = new StreamReader(entry.Open());
        return reader.ReadToEnd();
    }

    private static string Resolve(string baseDir, string href)
    {
        var hash = href.IndexOf('#');
        if (hash >= 0) href = href[..hash];
        var parts = new List<string>();
        foreach (var part in (baseDir + Uri.UnescapeDataString(href)).Split('/'))
        {
            if (part is "" or ".") continue;
            if (part == "..") { if (parts.Count > 0) parts.RemoveAt(parts.Count - 1); continue; }
            parts.Add(part);
        }
        return string.Join('/', parts);
    }

    private static string HtmlToText(string html)
    {
        html = Hidden().Replace(html, " ");
        html = BlockEnd().Replace(html, "\n");
        html = Tag().Replace(html, " ");
        var text = WebUtility.HtmlDecode(html);
        return string.Join("\n\n", text.Split('\n').Select(l => Spaces().Replace(l, " ").Trim()).Where(l => l.Length > 0));
    }

    private static string Clean(string html) => Spaces().Replace(WebUtility.HtmlDecode(Tag().Replace(html, " ")), " ").Trim();

    [GeneratedRegex(@"\n[ \t]*\n")] private static partial Regex BlankLine();
    [GeneratedRegex(@"[ \t ]+")] private static partial Regex Spaces();
    [GeneratedRegex(@"<(script|style|head)\b[^>]*>.*?</\1\s*>", RegexOptions.Singleline | RegexOptions.IgnoreCase)] private static partial Regex Hidden();
    [GeneratedRegex(@"<br\s*/?>|</(p|div|h[1-6]|li|blockquote|section|tr)\s*>", RegexOptions.IgnoreCase)] private static partial Regex BlockEnd();
    [GeneratedRegex(@"<[^>]+>")] private static partial Regex Tag();
    [GeneratedRegex(@"<h[1-3]\b[^>]*>(.*?)</h[1-3]\s*>", RegexOptions.Singleline | RegexOptions.IgnoreCase)] private static partial Regex Heading();
    [GeneratedRegex(@"<title\b[^>]*>(.*?)</title\s*>", RegexOptions.Singleline | RegexOptions.IgnoreCase)] private static partial Regex TitleTag();
}
