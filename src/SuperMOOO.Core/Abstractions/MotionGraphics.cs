namespace SuperMOOO.Core.Abstractions;

/// <summary>Trang đồ hoạ động (mẫu HyperFrames) cần mở. Root là thư mục tài nguyên offline (runtime, blocks, vendor); Page là đường dẫn tương đối của trang.
/// Scale nhân kích thước khung chụp (0,5 = xem trước nửa độ phân giải, bố cục giữ nguyên). VariablesJson ghi đè biến của mẫu;
/// Texts thay chữ của phần tử theo id; CssVars đặt biến CSS (--tên) trên khung gốc của mẫu; Files là file người dùng chọn (ảnh) phục vụ tại /__files/{khoá}.</summary>
public sealed record MotionPageRequest(string Root, string Page, int Width, int Height, double Scale, int Fps, bool Transparent,
    string VariablesJson, IReadOnlyDictionary<string, string> Texts, IReadOnlyDictionary<string, string> CssVars, IReadOnlyDictionary<string, string> Files);

/// <summary>Trang đã sẵn sàng tua: Duration theo timeline của mẫu; CaptureAsync trả JPEG (nền đặc) hoặc PNG (nền trong suốt).</summary>
public interface IMotionPage : IAsyncDisposable
{
    double Duration { get; }
    Task<byte[]> CaptureAsync(double seconds, CancellationToken ct);
}

/// <summary>Trình duyệt headless chạy mẫu HTML offline (chặn mọi request ra ngoài).</summary>
public interface IMotionBrowser
{
    Task<IMotionPage> OpenAsync(MotionPageRequest request, CancellationToken ct);
}
