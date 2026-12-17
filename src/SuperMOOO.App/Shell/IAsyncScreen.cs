namespace SuperMOOO.App.Shell;

/// <summary>Màn có khởi tạo bất đồng bộ; smoke test chờ xong rồi mới coi là "mở được".</summary>
public interface IAsyncScreen
{
    Task WhenLoadedAsync();
}

/// <summary>Màn có nhiều mục con; GoToPage với tham số "Sxx:mục" mở thẳng mục đó.</summary>
public interface ISectionScreen
{
    void OpenSection(string id);
}
