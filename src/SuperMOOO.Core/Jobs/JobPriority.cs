namespace SuperMOOO.Core.Jobs;

/// <summary>
/// Mức ưu tiên job (số nhỏ chạy trước). Interactive: thao tác ngắn người dùng đang chờ trên màn, được slot riêng của lane và không
/// xếp lượt media sau render dài. Background: job do tự động hoá tạo hàng loạt, nhường mọi thao tác tay.
/// </summary>
public static class JobPriority
{
    public const int Interactive = 2;
    public const int Normal = 5;
    public const int Background = 8;

    private static readonly AsyncLocal<int?> Ambient = new();
    private static readonly AsyncLocal<bool> Running = new();

    /// <summary>Mức ưu tiên tối thiểu cho mọi job xếp trong phạm vi (dùng cho tự động hoá gọi lại service của màn).</summary>
    public static int? Current => Ambient.Value;

    /// <summary>Đang chạy bên trong một job Interactive: lệnh ffmpeg của nó không chờ lượt media.</summary>
    public static bool InteractiveRunning => Running.Value;

    public static IDisposable Begin(int priority)
    {
        var previous = Ambient.Value;
        Ambient.Value = priority;
        return new Scope(() => Ambient.Value = previous);
    }

    public static IDisposable BeginRun(int priority)
    {
        var previous = Running.Value;
        Running.Value = priority <= Interactive;
        return new Scope(() => Running.Value = previous);
    }

    private sealed class Scope(Action restore) : IDisposable
    {
        public void Dispose() => restore();
    }
}
