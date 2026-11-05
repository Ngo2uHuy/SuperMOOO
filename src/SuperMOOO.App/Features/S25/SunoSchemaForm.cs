using System.Globalization;
using System.Text.Json.Nodes;
using System.Windows;
using System.Windows.Controls;
using SuperMOOO.App.Controls;

namespace SuperMOOO.App.Features.S25;

internal sealed class SunoSchemaForm : StackPanel
{
    private readonly JsonObject _root;
    private readonly Func<JsonNode?> _read;

    public SunoSchemaForm(JsonObject schema)
    {
        _root = schema;
        _read = Build(this, schema, "", true, 0);
    }

    public JsonObject Read() => _read() as JsonObject ?? new JsonObject();

    private Func<JsonNode?> Build(Panel parent, JsonObject schema, string name, bool required, int depth)
    {
        if (depth > 8) throw Unsupported(name);
        if (schema["$ref"]?.GetValue<string>() is { } reference)
        {
            if (!reference.StartsWith("#/", StringComparison.Ordinal)) throw Unsupported(name);
            JsonNode? target = _root;
            foreach (var segment in reference[2..].Split('/')) target = target?[segment.Replace("~1", "/").Replace("~0", "~")];
            return Build(parent, target as JsonObject ?? throw Unsupported(name), name, required, depth + 1);
        }
        if (schema.ContainsKey("oneOf") || schema.ContainsKey("anyOf") || schema.ContainsKey("allOf")) throw Unsupported(name);
        var type = schema["type"] is JsonArray types ? types.Select(x => x?.GetValue<string>()).FirstOrDefault(x => x != "null")
            : schema["type"]?.GetValue<string>();
        type ??= schema.ContainsKey("properties") || name.Length == 0 ? "object" : "string";
        var title = schema["title"]?.GetValue<string>() ?? name;
        if (title.Length > 0) parent.Children.Add(new TextBlock { Text = title + (required ? " *" : ""), Margin = new Thickness(0, 8, 0, 4), TextWrapping = TextWrapping.Wrap });
        if (schema["description"]?.GetValue<string>() is { Length: > 0 } hint)
            parent.Children.Add(new TextBlock { Text = hint, TextWrapping = TextWrapping.Wrap, Opacity = 0.7, Margin = new Thickness(0, 0, 0, 5) });
        if (schema["const"] is { } constant)
        {
            parent.Children.Add(new TextBlock { Text = constant.ToString() });
            return () => constant.DeepClone();
        }
        if (schema["enum"] is JsonArray options)
        {
            var values = options.Where(x => x is not null).Select(x => new SchemaOption(x!.ToString(), x)).ToList();
            var box = new ComboBox { ItemsSource = values, DisplayMemberPath = nameof(SchemaOption.Label), Margin = new Thickness(0, 0, 0, 8) };
            ComboSearch.SetIsEnabled(box, true);
            box.SelectedItem = values.FirstOrDefault(x => JsonNode.DeepEquals(x.Value, schema["default"]));
            parent.Children.Add(box);
            return () => box.SelectedItem is SchemaOption choice ? choice.Value.DeepClone() : required ? throw Missing(title) : null;
        }
        if (type == "object")
        {
            var children = new StackPanel { Margin = new Thickness(name.Length == 0 ? 0 : 12, 0, 0, 8) }; parent.Children.Add(children);
            var fields = new List<(string Name, Func<JsonNode?> Read)>();
            var needed = (schema["required"] as JsonArray ?? []).Select(x => x!.GetValue<string>()).ToHashSet();
            foreach (var property in schema["properties"] as JsonObject ?? [])
                fields.Add((property.Key, Build(children, property.Value as JsonObject ?? throw Unsupported(property.Key), property.Key, needed.Contains(property.Key), depth + 1)));
            return () =>
            {
                var result = new JsonObject();
                foreach (var field in fields) if (field.Read() is { } value) result[field.Name] = value;
                return result.Count > 0 || required ? result : null;
            };
        }
        if (type == "array")
        {
            if (schema["items"] is not JsonObject itemSchema) throw Unsupported(name);
            var items = new StackPanel(); parent.Children.Add(items);
            var readers = new List<Func<JsonNode?>>();
            var add = new Wpf.Ui.Controls.Button { Content = "Thêm mục", Margin = new Thickness(0, 4, 0, 8) };
            parent.Children.Add(add);
            add.Click += (_, _) =>
            {
                var max = schema["maxItems"]?.GetValue<int>() ?? 100;
                if (readers.Count >= Math.Min(max, 100)) return;
                var row = new StackPanel { Margin = new Thickness(12, 0, 0, 8) };
                var read = Build(row, itemSchema, "Mục", true, depth + 1);
                var remove = new Wpf.Ui.Controls.Button { Content = "Bỏ mục", HorizontalAlignment = HorizontalAlignment.Left };
                remove.Click += (_, _) => { items.Children.Remove(row); readers.Remove(read); };
                row.Children.Add(remove); items.Children.Add(row); readers.Add(read);
            };
            return () =>
            {
                if (readers.Count == 0 && !required) return null;
                var min = schema["minItems"]?.GetValue<int>() ?? 0;
                if (readers.Count < min) throw new ArgumentException($"{title}: cần ít nhất {min} mục.");
                return new JsonArray(readers.Select(r => r()).ToArray());
            };
        }
        if (type == "boolean")
        {
            var box = new CheckBox { Content = "Bật", IsThreeState = !required, IsChecked = schema["default"]?.GetValue<bool>() ?? (required ? false : null), Margin = new Thickness(0, 0, 0, 8) };
            parent.Children.Add(box); return () => box.IsChecked is { } value ? JsonValue.Create(value) : null;
        }
        if (type is not ("string" or "number" or "integer")) throw Unsupported(name);
        var text = new Wpf.Ui.Controls.TextBox { Text = schema["default"]?.ToString() ?? "", TextWrapping = TextWrapping.Wrap,
            AcceptsReturn = type == "string", MinHeight = type == "string" ? 60 : 0, Margin = new Thickness(0, 0, 0, 8) };
        parent.Children.Add(text);
        return () =>
        {
            var value = text.Text;
            if (string.IsNullOrWhiteSpace(value)) return required ? throw Missing(title) : null;
            if (type == "string") return JsonValue.Create(value);
            if (!double.TryParse(value, NumberStyles.Float, CultureInfo.CurrentCulture, out var number) && !double.TryParse(value, NumberStyles.Float, CultureInfo.InvariantCulture, out number)
                || !double.IsFinite(number)) throw new ArgumentException($"{title}: nhập số hợp lệ.");
            if (schema["minimum"] is JsonValue min && number < min.GetValue<double>() || schema["maximum"] is JsonValue max && number > max.GetValue<double>())
                throw new ArgumentException($"{title}: số nằm ngoài giới hạn Suno cho phép.");
            if (type == "integer")
            {
                if (Math.Truncate(number) != number || number < long.MinValue || number >= long.MaxValue) throw new ArgumentException($"{title}: nhập số nguyên hợp lệ.");
                return JsonValue.Create((long)number);
            }
            return JsonValue.Create(number);
        };
    }

    private static ArgumentException Missing(string title) => new($"Nhập trường bắt buộc: {title}.");
    private static NotSupportedException Unsupported(string title) => new($"Cấu trúc trường '{title}' của công cụ Suno này chưa được hỗ trợ trong biểu mẫu. Dùng thư viện Suno rồi nhập file nhạc vào playlist.");
    private sealed record SchemaOption(string Label, JsonNode Value);
}
