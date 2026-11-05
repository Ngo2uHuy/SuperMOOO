namespace SuperMOOO.Social.Listening;

public sealed record MusicChartFilter(string Platform, string Country, string Period);
public sealed record MusicChartRow(string Id, int Rank, string Title, string Artist, string Url, string Genre,
    long? MetricValue, string MetricKind, int? PreviousRank = null);
public sealed record MusicChartSnapshot(MusicChartFilter Filter, string SourceUrl, string SourceTitle,
    DateOnly? ChartDate, DateTimeOffset FetchedAt, IReadOnlyList<MusicChartRow> Rows,
    bool FromCache = false, bool Imported = false, DateOnly? ComparedAt = null);
public sealed record MusicChartSource(string Id, string Name, bool SupportsLive, string Hint, string Url);
public sealed record MusicChartOption(string Value, string Label);

public static class MusicChartsCatalog
{
    public static IReadOnlyList<MusicChartSource> Sources { get; } =
    [
        new("apple", "Apple Music", true, "Most Played: thứ hạng bài hát theo quốc gia. Nguồn không công bố số lượt nghe hoặc kỳ thống kê; chỉ tải bảng hiện tại, không thay bằng lượt mua iTunes.", "https://rss.marketingtools.apple.com/"),
        new("spotify", "Spotify", false, "Chưa tự động tích hợp. Nhập CSV tải từ Spotify Charts; streams là lượt nghe do bảng nguồn báo cáo.", "https://charts.spotify.com/"),
        new("youtube_music", "YouTube Music", false, "Chưa tự động tích hợp. YouTube Charts có bảng bài hát/video; lượt xem không phải lượt nghe riêng trong YouTube Music.", "https://charts.youtube.com/"),
        new("tiktok", "TikTok", false, "Chưa tự động tích hợp bảng bài hát. Thứ hạng/số video dùng âm thanh trong Creative Center không phải lượt nghe.", "https://ads.tiktok.com/business/creativecenter/inspiration/popular/music/pc/en"),
        new("facebook", "Facebook", false, "Chưa có nguồn tích hợp cho bảng bài hát nghe nhiều theo quốc gia. Không thay bằng lượt xem Reels hoặc số bài đăng.", "https://www.facebook.com/sound/collection/"),
        new("soundcloud", "SoundCloud", false, "Chưa tự động tích hợp. Chỉ nhập thứ hạng/chỉ số mà bảng nguồn thực sự công bố.", "https://soundcloud.com/charts"),
        new("deezer", "Deezer", false, "Chưa tự động tích hợp bảng theo quốc gia. Không coi chỉ số rank nội bộ của track là số lượt nghe.", "https://www.deezer.com/channels/charts"),
        new("melon", "Melon · Hàn Quốc", false, "Chưa tự động tích hợp. Bảng Hàn Quốc; thứ hạng tổng hợp của nguồn không tương đương số lượt nghe.", "https://www.melon.com/chart/"),
        new("genie", "Genie · Hàn Quốc", false, "Chưa tự động tích hợp. Nhập bảng nguồn Hàn Quốc và ghi rõ kỳ thống kê.", "https://www.genie.co.kr/chart/top200"),
        new("qq", "QQ Music · Trung Quốc", false, "Chưa tự động tích hợp. Có nhiều bảng/điểm số khác nhau; không đổi điểm thành lượt nghe.", "https://y.qq.com/n/ryqq/toplist"),
        new("netease", "NetEase Cloud Music · Trung Quốc", false, "Chưa tự động tích hợp. Ghi đúng bảng và chỉ số khi nhập dữ liệu.", "https://music.163.com/#/discover/toplist"),
        new("zing", "Zing MP3 · Việt Nam", false, "Chưa tự động tích hợp. #zingchart là thứ hạng riêng của nguồn, không suy diễn tổng lượt nghe.", "https://zingmp3.vn/zing-chart"),
        new("nhaccuatui", "NhacCuaTui · Việt Nam", false, "Chưa tự động tích hợp. Nhập dữ liệu bảng nguồn có ngày và phạm vi rõ ràng.", "https://www.nhaccuatui.com/bai-hat/top-20.html"),
        new("line", "LINE Music · Nhật Bản", false, "Chưa tự động tích hợp. Nhập bảng Nhật Bản với đúng kỳ của nguồn.", "https://music.line.me/webapp/chart"),
        new("jiosaavn", "JioSaavn · Ấn Độ", false, "Chưa tự động tích hợp. Các playlist ngôn ngữ không mặc nhiên là bảng lượt nghe toàn quốc.", "https://www.jiosaavn.com/featured-playlists"),
        new("anghami", "Anghami · Trung Đông/Bắc Phi", false, "Chưa tự động tích hợp. Chọn đúng quốc gia và bảng do nguồn công bố.", "https://play.anghami.com/charts")
    ];

    public static IReadOnlyList<MusicChartOption> Countries { get; } =
    [.. TrendCatalog.RegionNames.Select(p => new MusicChartOption(p.Key, p.Value)),
        new("CN", "Trung Quốc"), new("IN", "Ấn Độ"), new("SA", "Ả Rập Xê Út"), new("AE", "Các Tiểu vương quốc Ả Rập Thống nhất"),
        new("EG", "Ai Cập"), new("MA", "Ma Rốc"), new("ZA", "Nam Phi"), new("MX", "Mexico"), new("ES", "Tây Ban Nha"), new("IT", "Ý")];

    public static IReadOnlyList<MusicChartOption> Periods { get; } =
    [new("current", "Hiện tại (kỳ do nguồn quy định)"), new("daily", "Theo ngày (nhập CSV)"), new("weekly", "Theo tuần (nhập CSV)")];

    public static string SourceUrl(MusicChartFilter filter) => filter.Platform == "apple"
        ? $"https://rss.applemarketingtools.com/api/v2/{filter.Country.ToLowerInvariant()}/music/most-played/100/songs.json"
        : Sources.First(s => s.Id == filter.Platform).Url;

    public static string MetricLabel(string kind) => kind switch
    {
        "rank" => "Chỉ thứ hạng", "streams" => "Lượt nghe", "views" => "Lượt xem", "videos" => "Số video sử dụng", _ => kind
    };
}
