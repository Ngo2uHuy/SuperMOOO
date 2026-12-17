using System.Collections.ObjectModel;
using System.Globalization;
using System.Text.Json.Nodes;
using SuperMOOO.AI.Catalog;
using SuperMOOO.AI.Llm;
using SuperMOOO.Core.Models;
using SuperMOOO.Publishing.Connectors;
using SuperMOOO.Publishing.Contracts;
using SuperMOOO.Publishing.Publications;

namespace SuperMOOO.App.Features.S14;

public sealed partial class LocalizationRow(string language) : ObservableObject
{
    public string Language { get; } = language;

    [ObservableProperty]
    public partial string Title { get; set; } = "";

    [ObservableProperty]
    public partial string Description { get; set; } = "";
}

public sealed record SubtitleRow(string Language, string Path)
{
    public string FileName => System.IO.Path.GetFileName(Path);
}

/// <summary>Tuỳ chọn YouTube đa ngôn ngữ dùng chung cho mọi kênh YouTube được chọn: ngôn ngữ, bản dịch, thumbnail, phụ đề, bình luận đầu.</summary>
public sealed partial class ComposeViewModel
{
    public IReadOnlyList<S23.Opt> YouTubeLanguages { get; } =
        [new("", "(Theo ngôn ngữ của video)"), .. LanguageCatalog.All.Select(l => new S23.Opt(l.Code, $"{l.Name} ({l.Code})"))];

    public IReadOnlyList<S23.Opt> SubtitleLanguages { get; } = [.. LanguageCatalog.All.Select(l => new S23.Opt(l.Code, $"{l.Name} ({l.Code})"))];

    public ObservableCollection<LocalizationRow> Localizations { get; } = [];
    public ObservableCollection<SubtitleRow> Subtitles { get; } = [];

    [ObservableProperty]
    public partial string YouTubeDefaultLanguage { get; set; } = "";

    [ObservableProperty]
    public partial string TranslateLanguages { get; set; } = "";

    [ObservableProperty]
    public partial string ThumbnailPath { get; set; } = "";

    [ObservableProperty]
    public partial string SubtitleLanguage { get; set; } = "en-US";

    [ObservableProperty]
    public partial SubtitleRow? SelectedSubtitle { get; set; }

    [ObservableProperty]
    public partial string FirstComment { get; set; } = "";

    [RelayCommand]
    private void PickThumbnail()
    {
        if (dialogs.OpenFile("Chọn thumbnail (JPG/PNG ≤ 2 MB)", "Ảnh|*.jpg;*.jpeg;*.png") is { } path) ThumbnailPath = path;
    }

    [RelayCommand]
    private void ClearThumbnail() => ThumbnailPath = "";

    [RelayCommand]
    private void AddSubtitle()
    {
        if (string.IsNullOrWhiteSpace(SubtitleLanguage)) { dialogs.Error("Chọn ngôn ngữ của phụ đề trước."); return; }
        if (dialogs.OpenFile("Chọn file phụ đề", "Phụ đề|*.srt;*.vtt;*.sbv") is not { } path) return;
        // Mỗi ngôn ngữ một file: YouTube coi hai track cùng ngôn ngữ và cùng tên là trùng.
        if (Subtitles.FirstOrDefault(s => s.Language == SubtitleLanguage) is { } old) Subtitles.Remove(old);
        Subtitles.Add(new SubtitleRow(SubtitleLanguage, path));
    }

    [RelayCommand]
    private void RemoveSubtitle()
    {
        if (SelectedSubtitle is { } row) Subtitles.Remove(row);
    }

    [RelayCommand]
    private void ClearLocalizations() => Localizations.Clear();

    /// <summary>Hồ sơ thị trường của tài khoản đích (S23); null khi tài khoản chưa gán hồ sơ.</summary>
    private MarketProfile? MarketOf(TargetViewModel target) =>
        settings.Get<MarketSettings>(MarketSettings.Section).ProfileOf(target.Destination.ConnectionId);

    private List<MarketProfile> SelectedMarkets(TargetViewModel? target) =>
        [.. (target is null ? Targets.Where(t => t.IsSelected) : [target]).Select(MarketOf).OfType<MarketProfile>().DistinctBy(m => m.Id)];

    /// <summary>Ngữ cảnh viết cho AI: ngôn ngữ thị trường (khi mọi tài khoản đích cùng một ngôn ngữ khác tiếng Việt) + ngách/từ khoá kênh.</summary>
    private string MarketPrompt(TargetViewModel? target, out bool foreign)
    {
        var markets = SelectedMarkets(target);
        var languages = markets.Select(m => m.Language).Where(l => l.Length > 0).Distinct(StringComparer.OrdinalIgnoreCase).ToList();
        var language = languages.Count == 1 && !languages[0].StartsWith("vi", StringComparison.OrdinalIgnoreCase) ? languages[0] : null;
        foreign = language is not null;
        var context = "";
        var niches = markets.Select(m => m.Niche).Where(n => n.Length > 0).Distinct().ToList();
        var keywords = markets.Select(m => m.ChannelKeywords).Where(k => k.Length > 0).Distinct().ToList();
        if (niches.Count > 0) context += $"Ngách của kênh: {string.Join("; ", niches)}. ";
        if (keywords.Count > 0) context += $"Từ khoá chủ đạo của kênh (ưu tiên dùng tự nhiên): {string.Join(", ", keywords)}. ";
        if (language is null) return context;
        var country = markets.Select(m => m.Country).FirstOrDefault(c => c.Length == 2);
        return context + $"Khán giả mục tiêu: người xem bản ngữ {LanguageName(language)} ({language})"
            + (country is null ? "" : $" ở thị trường {country}") + ". Viết toàn bộ title, description, tags bằng ngôn ngữ đó, "
            + "giọng văn tự nhiên như người bản ngữ (không dịch word-by-word từ tiếng Việt). Title kiểu hook gây tò mò, tối đa 60 ký tự. ";
    }

    private static string LanguageName(string code)
    {
        try { return CultureInfo.GetCultureInfo(code).EnglishName; }
        catch (CultureNotFoundException) { return code; }
    }

    [RelayCommand]
    private async Task TranslateLocalizationsAsync()
    {
        var source = Targets.FirstOrDefault(t => t.IsSelected && t.IsYouTube);
        var title = FirstText(Title, source?.Title);
        var description = FirstText(Description, source?.Description);
        if (title.Length == 0) { dialogs.Error("Nhập tiêu đề chung (hoặc tiêu đề của kênh YouTube) trước khi dịch."); return; }
        if (TranslateLanguages.Trim().Length == 0)
            TranslateLanguages = string.Join(", ", SelectedMarkets(null).Select(m => m.Language).Where(l => l.Length > 0).Distinct(StringComparer.OrdinalIgnoreCase));
        var languages = TranslateLanguages.Split([',', ';', ' '], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .Distinct(StringComparer.OrdinalIgnoreCase).Where(l => !string.Equals(l, YouTubeDefaultLanguage, StringComparison.OrdinalIgnoreCase)).ToList();
        if (languages.Count == 0) { dialogs.Error("Nhập các mã ngôn ngữ cần dịch (vd en-US, ko, de) hoặc gán hồ sơ thị trường cho tài khoản ở S23."); return; }
        if (languages.FirstOrDefault(l => !YouTubePostRules.IsLanguage(l)) is { } bad) { dialogs.Error($"Mã ngôn ngữ \"{bad}\" không hợp lệ."); return; }
        if (IsBusy) return;
        IsBusy = true;
        try
        {
            var prompt = "Dịch tiêu đề và mô tả video YouTube dưới đây sang các ngôn ngữ: " + string.Join(", ", languages.Select(l => $"{l} ({LanguageName(l)})"))
                + ". Viết tự nhiên như người bản ngữ, tiêu đề giữ tính gây tò mò, tối đa 100 ký tự (ưu tiên ≤ 60), không dùng ký tự < hoặc >; "
                + "giữ nguyên link, hashtag, tên riêng. Trả về JSON object, khoá là đúng mã ngôn ngữ đã cho, giá trị là {\"title\": string, \"description\": string}.\n"
                + $"TIÊU ĐỀ: {title}\nMÔ TẢ:\n{description}";
            var reply = await llm.Get(ScriptAi.ProviderId).CompleteAsync(new LlmRequest([new ChatMessage(ChatRole.User, prompt)],
                Model: string.IsNullOrWhiteSpace(ScriptAi.Model) ? null : ScriptAi.Model.Trim(), MaxTokens: 4096, Temperature: 0.3, JsonOutput: true), default);
            var json = JsonNode.Parse(reply.Text.Trim().Trim('`').Replace("json\n", "", StringComparison.Ordinal))?.AsObject()
                ?? throw new FormatException("AI không trả JSON.");
            var missing = new List<string>();
            foreach (var lang in languages)
            {
                var node = json.FirstOrDefault(p => string.Equals(p.Key, lang, StringComparison.OrdinalIgnoreCase)).Value;
                var t = node?["title"]?.GetValue<string>()?.Replace("<", "").Replace(">", "").Trim() ?? "";
                if (t.Length == 0) { missing.Add(lang); continue; }
                var row = Localizations.FirstOrDefault(r => r.Language == lang);
                if (row is null) Localizations.Add(row = new LocalizationRow(lang));
                row.Title = t.Length > 100 ? t[..100] : t;
                row.Description = node?["description"]?.GetValue<string>()?.Replace("<", "").Replace(">", "") ?? "";
            }
            if (missing.Count > 0) dialogs.Error("AI chưa dịch được: " + string.Join(", ", missing));
            else dialogs.Info("Dịch tiêu đề/mô tả", $"Đã tạo bản dịch cho {languages.Count} ngôn ngữ. Kiểm tra lại trước khi đăng.");
        }
        catch (Exception ex) when (ex is ProviderException or System.Text.Json.JsonException or InvalidOperationException or FormatException)
        {
            dialogs.Error("AI chưa dịch được: " + ex.Message);
        }
        finally
        {
            IsBusy = false;
        }
    }

    /// <summary>Tuỳ chọn gửi kèm bài YouTube; null khi không đặt gì.</summary>
    private YouTubePostOptionsDto? YouTubeOptions()
    {
        var localizations = Localizations.Where(r => r.Title.Trim().Length > 0)
            .ToDictionary(r => r.Language, r => new LocalizedText(r.Title.Trim(), r.Description), StringComparer.OrdinalIgnoreCase);
        var subtitles = Subtitles.ToDictionary(s => s.Language, s => s.Path, StringComparer.OrdinalIgnoreCase);
        var options = new YouTubePostOptionsDto(
            string.IsNullOrWhiteSpace(YouTubeDefaultLanguage) ? null : YouTubeDefaultLanguage.Trim(),
            localizations.Count > 0 ? localizations : null,
            string.IsNullOrWhiteSpace(ThumbnailPath) ? null : ThumbnailPath.Trim(),
            subtitles.Count > 0 ? subtitles : null,
            string.IsNullOrWhiteSpace(FirstComment) ? null : FirstComment.Trim());
        return options == new YouTubePostOptionsDto() ? null : options;
    }

    /// <summary>Kiểm tra sớm ở UI (cùng luật với tầng đăng) để người dùng sửa trước khi bấm đăng.</summary>
    private void ValidateYouTube(YouTubePostOptionsDto options)
    {
        if (YouTubePostRules.Validate(options) is { Count: > 0 } errors) throw new InvalidOperationException("YouTube: " + string.Join(" ", errors));
    }
}
