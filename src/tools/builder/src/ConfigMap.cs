using System.Globalization;
using System.Text.Json;
using Tomlyn;
using Tomlyn.Model;

namespace Resonate.Builder;

/// <summary>Flattened string-keyed configuration values.</summary>
public sealed class ConfigMap
{
    private readonly SortedDictionary<string, string> _values = new(StringComparer.Ordinal);

    public IEnumerable<string> Keys => _values.Keys;

    public int Count => _values.Count;

    public static ConfigMap FromJson(string json)
    {
        ConfigMap map = new();
        map.LoadJson(json);
        return map;
    }

    public static ConfigMap FromToml(string toml)
    {
        ConfigMap map = new();
        map.LoadToml(toml);
        return map;
    }

    public static ConfigMap FromFile(string path)
    {
        ConfigMap map = new();
        map.LoadFile(path);
        return map;
    }

    public static ConfigMap FromEnvironment(string prefix = "RESONATE_")
    {
        ConfigMap map = new();
        map.LoadEnvironment(prefix);
        return map;
    }

    /// <summary>Merge layers in order; later layers override earlier keys.</summary>
    public static ConfigMap FromLayers(params ConfigMap[] layers)
    {
        ConfigMap map = new();
        foreach (ConfigMap layer in layers)
        {
            map.Overlay(layer);
        }
        return map;
    }

    public ConfigMap Clone()
    {
        ConfigMap clone = new();
        foreach ((string key, string value) in _values)
        {
            clone._values.Add(key, value);
        }
        return clone;
    }

    public void Overlay(ConfigMap layer)
    {
        ArgumentNullException.ThrowIfNull(layer);
        foreach ((string key, string value) in layer._values)
        {
            _values[key] = value;
        }
    }

    public void OverlayEnvironment(string prefix = "RESONATE_")
    {
        Overlay(FromEnvironment(prefix));
    }

    public void LoadFile(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            throw new BuilderException("config.invalid-path", "configuration file path must not be empty");
        }
        string text;
        try
        {
            text = File.ReadAllText(path);
        }
        catch (Exception exception) when (
            exception is IOException
                or UnauthorizedAccessException
                or ArgumentException
                or NotSupportedException)
        {
            throw new BuilderException(
                "config.io",
                $"failed to read configuration file '{path}': {exception.Message}",
                exception);
        }
        string extension = Path.GetExtension(path).ToLowerInvariant();
        switch (extension)
        {
            case ".toml":
                LoadToml(text);
                break;
            case ".json":
                LoadJson(text);
                break;
            default:
                throw new BuilderException(
                    "config.unsupported-format",
                    $"unsupported configuration file extension '{extension}' for '{path}'");
        }
    }

    /// <summary>
    /// Load environment variables starting with <paramref name="prefix"/>.
    /// Double underscores in the remaining name become dots and keys are
    /// lowercased (for example RESONATE_BUILD__PROFILE -> build.profile).
    /// </summary>
    public void LoadEnvironment(string prefix = "RESONATE_")
    {
        if (string.IsNullOrEmpty(prefix))
        {
            throw new BuilderException("config.invalid-prefix", "environment prefix must not be empty");
        }
        SortedDictionary<string, string> selected = new(StringComparer.Ordinal);
        System.Collections.IDictionary variables = Environment.GetEnvironmentVariables();
        foreach (System.Collections.DictionaryEntry entry in variables)
        {
            string name = entry.Key?.ToString() ?? string.Empty;
            if (!name.StartsWith(prefix, StringComparison.Ordinal))
            {
                continue;
            }
            string key = NormalizeEnvironmentKey(name[prefix.Length..]);
            if (!selected.TryAdd(key, entry.Value?.ToString() ?? string.Empty))
            {
                throw new BuilderException(
                    "config.duplicate-key",
                    $"duplicate configuration key '{key}' from environment");
            }
        }
        foreach ((string key, string value) in selected)
        {
            Add(key, value);
        }
    }

    private static string NormalizeEnvironmentKey(string raw)
    {
        if (raw.Length == 0)
        {
            throw new BuilderException("config.invalid-key", "environment configuration key must not be empty");
        }
        string key = raw.Replace("__", ".", StringComparison.Ordinal).ToLowerInvariant();
        if (key.Length == 0
            || key[0] == '.'
            || key[^1] == '.'
            || key.Contains("..", StringComparison.Ordinal))
        {
            throw new BuilderException(
                "config.invalid-key",
                $"invalid environment configuration key '{raw}'");
        }
        return key;
    }

    public void LoadToml(string toml)
    {
        TomlTable? table;
        try
        {
            table = TomlSerializer.Deserialize<TomlTable>(toml);
        }
        catch (TomlException exception)
        {
            throw new BuilderException("config.invalid-toml", exception.Message, exception);
        }
        if (table is null)
        {
            throw new BuilderException("config.invalid", "configuration root must be a TOML table");
        }
        FlattenTomlTable(table, string.Empty);
    }

    public void LoadJson(string json)
    {
        try
        {
            using JsonDocument document = JsonDocument.Parse(json);
            if (document.RootElement.ValueKind != JsonValueKind.Object)
            {
                throw new BuilderException("config.invalid", "configuration root must be a JSON object");
            }
            Flatten(document.RootElement, string.Empty);
        }
        catch (JsonException exception)
        {
            throw new BuilderException("config.invalid-json", exception.Message, exception);
        }
    }

    public void Set(string key, string value)
    {
        if (string.IsNullOrEmpty(key))
        {
            throw new BuilderException("config.invalid-key", "configuration key must not be empty");
        }
        _values[key] = value;
    }

    public bool TryGet(string key, out string? value)
    {
        if (_values.TryGetValue(key, out string? found))
        {
            value = found;
            return true;
        }
        value = null;
        return false;
    }

    public string GetString(string key)
    {
        if (!_values.TryGetValue(key, out string? value))
        {
            throw new BuilderException("config.missing-key", $"configuration key '{key}' is missing");
        }
        return value;
    }

    public bool GetBool(string key)
    {
        string value = GetString(key);
        if (bool.TryParse(value, out bool parsed))
        {
            return parsed;
        }
        throw new BuilderException(
            "config.invalid-value",
            $"configuration key '{key}' is not a boolean: '{value}'");
    }

    public long GetInt64(string key)
    {
        string value = GetString(key);
        if (long.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out long parsed))
        {
            return parsed;
        }
        throw new BuilderException(
            "config.invalid-value",
            $"configuration key '{key}' is not an integer: '{value}'");
    }

    public double GetDouble(string key)
    {
        string value = GetString(key);
        if (double.TryParse(value, NumberStyles.Float, CultureInfo.InvariantCulture, out double parsed))
        {
            return parsed;
        }
        throw new BuilderException(
            "config.invalid-value",
            $"configuration key '{key}' is not a number: '{value}'");
    }

    private void Flatten(JsonElement element, string prefix)
    {
        switch (element.ValueKind)
        {
            case JsonValueKind.Object:
                foreach (JsonProperty property in element.EnumerateObject())
                {
                    if (property.Name.Length == 0)
                    {
                        throw new BuilderException("config.invalid-key", "configuration key must not be empty");
                    }
                    string key = prefix.Length == 0 ? property.Name : $"{prefix}.{property.Name}";
                    Flatten(property.Value, key);
                }
                break;
            case JsonValueKind.Array:
                int index = 0;
                foreach (JsonElement item in element.EnumerateArray())
                {
                    string key = prefix.Length == 0 ? index.ToString(CultureInfo.InvariantCulture) : $"{prefix}.{index}";
                    Flatten(item, key);
                    index++;
                }
                break;
            case JsonValueKind.String:
                Add(prefix, element.GetString() ?? string.Empty);
                break;
            case JsonValueKind.Number:
                Add(prefix, element.GetRawText());
                break;
            case JsonValueKind.True:
                Add(prefix, "true");
                break;
            case JsonValueKind.False:
                Add(prefix, "false");
                break;
            case JsonValueKind.Null:
                throw new BuilderException("config.null", $"null value at '{prefix}' is not supported");
            default:
                throw new BuilderException("config.invalid", $"unsupported JSON value at '{prefix}'");
        }
    }

    private void FlattenTomlTable(TomlTable table, string prefix)
    {
        foreach ((string key, object? value) in table)
        {
            if (key.Length == 0)
            {
                throw new BuilderException("config.invalid-key", "configuration key must not be empty");
            }
            string full = prefix.Length == 0 ? key : $"{prefix}.{key}";
            FlattenTomlValue(value, full);
        }
    }

    private void FlattenTomlValue(object? value, string key)
    {
        switch (value)
        {
            case string text:
                Add(key, text);
                break;
            case long integer:
                Add(key, integer.ToString(CultureInfo.InvariantCulture));
                break;
            case double number:
                Add(key, number.ToString("R", CultureInfo.InvariantCulture));
                break;
            case bool flag:
                Add(key, flag ? "true" : "false");
                break;
            case TomlTable table:
                FlattenTomlTable(table, key);
                break;
            case TomlArray array:
                for (int index = 0; index < array.Count; index++)
                {
                    FlattenTomlValue(
                        array[index],
                        $"{key}.{index.ToString(CultureInfo.InvariantCulture)}");
                }
                break;
            case TomlTableArray tables:
                for (int index = 0; index < tables.Count; index++)
                {
                    FlattenTomlTable(
                        tables[index],
                        $"{key}.{index.ToString(CultureInfo.InvariantCulture)}");
                }
                break;
            default:
                throw new BuilderException("config.invalid", $"unsupported TOML value at '{key}'");
        }
    }

    private void Add(string key, string value)
    {
        if (IsInvalidPrefix(key))
        {
            throw new BuilderException("config.invalid-key", "configuration root must be a JSON object");
        }
        if (!_values.TryAdd(key, value))
        {
            throw new BuilderException("config.duplicate-key", $"duplicate configuration key '{key}'");
        }
    }

    private static bool IsInvalidPrefix(string key) => key.Length == 0 || key[0] == '.';
}
