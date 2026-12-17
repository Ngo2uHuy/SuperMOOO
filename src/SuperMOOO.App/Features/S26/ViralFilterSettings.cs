namespace SuperMOOO.App.Features.S26;

/// <summary>Bộ lọc lần chọn trước của từng tab S26 (mỗi tab một section "viral.filter.*", chỉ dùng các trường nó cần).</summary>
public sealed class ViralFilterSettings
{
    public string? Platform { get; set; }
    public string? Mode { get; set; }
    public string? Period { get; set; }
    public string? Region { get; set; }
    public List<string>? Platforms { get; set; }
}
