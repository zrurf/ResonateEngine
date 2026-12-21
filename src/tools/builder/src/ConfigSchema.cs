using System.Globalization;

namespace Resonate.Builder;

/// <summary>Supported scalar configuration field types.</summary>
public enum ConfigFieldType
{
    String,
    Boolean,
    Integer,
    Number,
}

/// <summary>Schema declaration for one configuration key.</summary>
public sealed record ConfigField(
    string Name,
    ConfigFieldType Type,
    bool Required = false,
    string? DefaultValue = null,
    string? Description = null,
    IReadOnlyList<string>? AllowedValues = null,
    double? Minimum = null,
    double? Maximum = null);

/// <summary>
/// Declarative task/plugin configuration schema. Validates flattened string
/// configuration values and can apply declared defaults before validation.
/// </summary>
public sealed class ConfigSchema
{
    private readonly List<ConfigField> _fields = [];
    private readonly Dictionary<string, ConfigField> _byName = new(StringComparer.Ordinal);

    public IReadOnlyList<ConfigField> Fields => _fields;

    public ConfigSchema Add(ConfigField field)
    {
        ArgumentNullException.ThrowIfNull(field);
        if (string.IsNullOrWhiteSpace(field.Name))
        {
            throw new BuilderException(
                "config.schema-invalid",
                "configuration schema field name must not be empty");
        }
        if (field.Name.Any(char.IsWhiteSpace))
        {
            throw new BuilderException(
                "config.schema-invalid",
                $"configuration schema field name '{field.Name}' must not contain whitespace");
        }
        if (!Enum.IsDefined(field.Type))
        {
            throw new BuilderException(
                "config.schema-invalid",
                $"configuration schema field '{field.Name}' has unknown type {field.Type}");
        }
        if (field.Minimum is { } minimum && !double.IsFinite(minimum))
        {
            throw new BuilderException(
                "config.schema-invalid",
                $"configuration schema field '{field.Name}' minimum must be finite");
        }
        if (field.Maximum is { } maximum && !double.IsFinite(maximum))
        {
            throw new BuilderException(
                "config.schema-invalid",
                $"configuration schema field '{field.Name}' maximum must be finite");
        }
        if (field.Minimum is { } minBound
            && field.Maximum is { } maxBound
            && minBound > maxBound)
        {
            throw new BuilderException(
                "config.schema-invalid",
                $"configuration schema field '{field.Name}' minimum exceeds maximum");
        }
        if (field.DefaultValue is { } defaultValue)
        {
            string? typeError = ValidateValue(field, defaultValue);
            if (typeError is not null)
            {
                throw new BuilderException(
                    "config.schema-invalid",
                    $"configuration schema field '{field.Name}' has invalid default value: {typeError}");
            }
        }
        if (!_byName.TryAdd(field.Name, field))
        {
            throw new BuilderException(
                "config.schema-invalid",
                $"configuration schema declares field '{field.Name}' more than once");
        }
        _fields.Add(field);
        return this;
    }

    public ConfigSchema Add(
        string name,
        ConfigFieldType type,
        bool required = false,
        string? defaultValue = null,
        string? description = null,
        IReadOnlyList<string>? allowedValues = null,
        double? minimum = null,
        double? maximum = null)
    {
        return Add(new ConfigField(
            name,
            type,
            required,
            defaultValue,
            description,
            allowedValues,
            minimum,
            maximum));
    }

    /// <summary>
    /// Return a new schema containing fields from this schema and
    /// <paramref name="other"/>. Identical duplicate declarations are accepted;
    /// conflicting definitions fail with <c>config.schema-conflict</c>.
    /// </summary>
    public ConfigSchema Merge(ConfigSchema other)
    {
        ArgumentNullException.ThrowIfNull(other);
        ConfigSchema merged = new();
        foreach (ConfigField field in _fields)
        {
            merged.Add(field);
        }
        foreach (ConfigField field in other._fields)
        {
            if (_byName.TryGetValue(field.Name, out ConfigField? existing))
            {
                if (!FieldsEqual(existing, field))
                {
                    throw new BuilderException(
                        "config.schema-conflict",
                        $"configuration schema field '{field.Name}' has conflicting definitions");
                }
                continue;
            }
            merged.Add(field);
        }
        return merged;
    }

    private static bool FieldsEqual(ConfigField left, ConfigField right)
    {
        return string.Equals(left.Name, right.Name, StringComparison.Ordinal)
            && left.Type == right.Type
            && left.Required == right.Required
            && string.Equals(left.DefaultValue, right.DefaultValue, StringComparison.Ordinal)
            && string.Equals(left.Description, right.Description, StringComparison.Ordinal)
            && ((left.AllowedValues is null && right.AllowedValues is null)
                || (left.AllowedValues is not null
                    && right.AllowedValues is not null
                    && left.AllowedValues.SequenceEqual(right.AllowedValues, StringComparer.Ordinal)))
            && left.Minimum == right.Minimum
            && left.Maximum == right.Maximum;
    }

    /// <summary>Return a copy of <paramref name="config"/> with missing defaults applied.</summary>
    public ConfigMap ApplyDefaults(ConfigMap config)
    {
        ArgumentNullException.ThrowIfNull(config);
        ConfigMap effective = config.Clone();
        foreach (ConfigField field in _fields)
        {
            if (field.DefaultValue is { } defaultValue && !effective.TryGet(field.Name, out _))
            {
                effective.Set(field.Name, defaultValue);
            }
        }
        return effective;
    }

    public IReadOnlyList<BuilderDiagnostic> Validate(ConfigMap config)
    {
        ArgumentNullException.ThrowIfNull(config);
        ConfigMap effective = ApplyDefaults(config);
        List<BuilderDiagnostic> diagnostics = [];
        foreach (ConfigField field in _fields)
        {
            if (!effective.TryGet(field.Name, out string? value))
            {
                if (field.Required)
                {
                    diagnostics.Add(new BuilderDiagnostic(
                        "config.schema-invalid",
                        DiagnosticSeverity.Error,
                        $"required configuration key '{field.Name}' is missing"));
                }
                continue;
            }
            string? error = ValidateValue(field, value ?? string.Empty);
            if (error is not null)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "config.schema-invalid",
                    DiagnosticSeverity.Error,
                    $"configuration key '{field.Name}' {error}"));
            }
        }
        return diagnostics;
    }

    private static string? ValidateValue(ConfigField field, string value)
    {
        if (field.AllowedValues is { } allowed && !allowed.Contains(value, StringComparer.Ordinal))
        {
            return $"value '{value}' is not one of [{string.Join(", ", allowed)}]";
        }
        switch (field.Type)
        {
            case ConfigFieldType.String:
                return null;
            case ConfigFieldType.Boolean:
                if (!bool.TryParse(value, out _))
                {
                    return $"value '{value}' is not a boolean";
                }
                return null;
            case ConfigFieldType.Integer:
                if (!long.TryParse(
                    value,
                    NumberStyles.Integer,
                    CultureInfo.InvariantCulture,
                    out long integer))
                {
                    return $"value '{value}' is not an integer";
                }
                return CheckRange(field, integer, value);
            case ConfigFieldType.Number:
                if (!double.TryParse(
                    value,
                    NumberStyles.Float,
                    CultureInfo.InvariantCulture,
                    out double number)
                    || !double.IsFinite(number))
                {
                    return $"value '{value}' is not a finite number";
                }
                return CheckRange(field, number, value);
            default:
                return $"type {field.Type} is not supported";
        }
    }

    private static string? CheckRange(ConfigField field, double value, string raw)
    {
        if (field.Minimum is { } minimum && value < minimum)
        {
            return $"value '{raw}' is below minimum {minimum.ToString(CultureInfo.InvariantCulture)}";
        }
        if (field.Maximum is { } maximum && value > maximum)
        {
            return $"value '{raw}' exceeds maximum {maximum.ToString(CultureInfo.InvariantCulture)}";
        }
        return null;
    }
}
