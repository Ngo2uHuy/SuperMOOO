using System.Windows;
using System.Windows.Controls;

namespace SuperMOOO.App.Features.S02;

/// <summary>Danh sách + trình sửa câu phụ đề; DataContext là <see cref="SubtitleEditorViewModel"/> (dùng ở S02 và nhúng vào S06).</summary>
public partial class SubtitleListPanel : UserControl
{
    public SubtitleListPanel()
    {
        InitializeComponent();
        DataContextChanged += (_, _) =>
        {
            if (DataContext is SubtitleEditorViewModel vm) TranslationColumn.Visibility = vm.ShowTranslation ? Visibility.Visible : Visibility.Collapsed;
        };
        // Con trỏ đọc trong lúc gõ chứ không lúc bấm nút Tách, vì bấm nút đã chuyển focus khỏi ô.
        EditTextBox.SelectionChanged += (_, _) =>
        {
            if (DataContext is SubtitleEditorViewModel vm) vm.EditTextCaret = EditTextBox.CaretIndex;
        };
    }

    private void OnSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (DataContext is SubtitleEditorViewModel vm) vm.SelectedRows = [.. Grid.SelectedItems.OfType<SubtitleRow>()];
    }
}
