namespace SuperMOOO.App.Controls;

/// <summary>ViewModel của màn có việc dang dở: khi thoát app, hộp xác nhận hiện thêm cảnh báo này.</summary>
public interface IExitGuard
{
    /// <summary>Nội dung cảnh báo khi thoát, null nếu không có gì dang dở.</summary>
    string? ExitWarning { get; }
}
