using System.IO;
using SuperMOOO.Core.Publishing;
using SuperMOOO.Media.Effects;
using SuperMOOO.Media.Ffmpeg;
using SuperMOOO.Publishing.Contracts;
using SuperMOOO.Publishing.Library;

namespace SuperMOOO.App.Features.S14;

[Service]
public sealed class PublishMediaPreparer(IContentRepository contents, ContentIngestService ingest, FfmpegRunner ffmpeg, AppPaths paths,
    EncoderDetector encoders, IRuntimeResources resources)
{
    public async Task<List<PublicationTargetRequest>> PrepareAsync(List<PublicationTargetRequest> items,
        IReadOnlyDictionary<string, string> platforms, bool strip, bool crop, string? logo, IProgress<string> progress, CancellationToken ct)
    {
        if (!strip && !crop && logo is null) return items;
        if (logo is not null && !File.Exists(logo)) throw new IOException("Không tìm thấy ảnh logo.");
        var mapped = new Dictionary<(string, string), string>();
        var result = new List<PublicationTargetRequest>();
        foreach (var item in items)
        {
            var platform = platforms[item.DestinationId];
            var key = (item.ContentItemId, crop ? platform : "");
            if (!mapped.TryGetValue(key, out var id))
            {
                var detail = await contents.GetAsync(item.ContentItemId, ct) ?? throw new IOException("Nội dung không còn trong kho.");
                var assets = detail.Assets.Where(a => a.Kind is MediaKind.Video or MediaKind.Image).OrderBy(a => a.Id).ToList();
                if (assets.Count == 0) throw new IOException("Nội dung không có ảnh hoặc video.");
                var outputs = new List<string>();
                foreach (var asset in assets)
                {
                    progress.Report($"Đang chuẩn bị {detail.Item.Title} · {platform} ({outputs.Count + 1}/{assets.Count})");
                    var image = asset.Kind == MediaKind.Image;
                    var output = Path.Combine(paths.CacheDir("publish-media"), Guid.NewGuid().ToString("N") + (image ? ".jpg" : ".mp4"));
                    List<string> args = ["-i", asset.StoredPath];
                    if (logo is not null) args.AddRange(["-i", logo]);
                    // Khung theo bảng "Xuất cho" dùng chung (cạnh ngắn 1080).
                    var target = ExportTargets.Find(platform switch
                    {
                        "TikTok" => "tiktok",
                        "Instagram" when !image => "instagram_reels",
                        "Instagram" => "instagram_feed",
                        "YouTube" => "youtube",
                        _ => "facebook_square"
                    });
                    var (width, height) = AspectRatio.Parse(target.Aspect).Canvas(1080, (0, 0));
                    var filter = crop ? $"scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height},setsar=1" : "null";
                    if (logo is not null)
                    {
                        args.AddRange(["-filter_complex", $"[0:v]{filter}[base];[1:v]scale=120:-1[logo];[base][logo]overlay=W-w-20:H-h-20:shortest=0:eof_action=repeat[v]", "-map", "[v]"]);
                    }
                    else if (crop) args.AddRange(["-vf", filter]);
                    else args.AddRange(["-map", "0:v:0"]);
                    if (strip) args.AddRange(["-map_metadata", "-1", "-map_chapters", "-1"]);
                    if (image) args.AddRange(["-frames:v", "1", "-q:v", "2", "-update", "1"]);
                    else args.AddRange(["-map", "0:a?"]);
                    var encode = !image && (crop || logo is not null);
                    var encoder = encode ? await encoders.SelectAsync(resources.Plan.Encoder, ct) : EncoderProfile.X264;
                    for (var attempt = 0; ; attempt++)
                    {
                        var profile = attempt == 0 ? encoder : EncoderProfile.X264;
                        List<string> run = [.. args];
                        if (encode) run.AddRange(profile.VideoArgs("fast", null, 20));
                        else if (!image) run.AddRange(["-c:v", "copy"]);
                        if (!image) run.AddRange(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]);
                        try
                        {
                            await ffmpeg.RunAsync(new FfmpegJob(run, output, Label: "Chuẩn bị media đăng bài"), null, ct);
                            break;
                        }
                        // Driver encoder phần cứng lỗi giữa chừng: làm lại bằng x264 thay vì hỏng cả lượt đăng.
                        catch (FfmpegException) when (attempt == 0 && profile != EncoderProfile.X264) { }
                    }
                    outputs.Add(output);
                }
                id = assets[0].Kind == MediaKind.Image
                    ? (await ingest.IngestImagesAsync(outputs, detail.Item.Title, ct)).ContentId
                    : (await ingest.IngestAsync(LooseFileReader.Build(outputs[0], LibrarySources.Manual, null, false)
                        with { Title = detail.Item.Title, IsAiGenerated = detail.Item.IsAiGenerated }, ct)).ContentId;
                mapped.Add(key, id);
            }
            result.Add(item with { ContentItemId = id });
        }
        return result;
    }
}

public sealed partial class ComposeViewModel
{
    [ObservableProperty] public partial bool StripMetadata { get; set; }
    [ObservableProperty] public partial bool AutoCrop { get; set; }
    [ObservableProperty] public partial bool AddWatermark { get; set; }
    [ObservableProperty] public partial string LogoPath { get; set; } = "";
    [RelayCommand]
    private void PickLogo()
    {
        if (dialogs.OpenFile("Chọn logo", "Ảnh|*.png;*.jpg;*.jpeg;*.webp") is { } path) LogoPath = path;
    }
}
