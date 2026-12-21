using System.Globalization;

namespace Resonate.Builder;

/// <summary>Semantic version used by module declarations and dependency constraints.</summary>
internal readonly record struct ModuleSemanticVersion(int Major, int Minor, int Patch)
    : IComparable<ModuleSemanticVersion>
{
    public static bool TryParse(string? text, out ModuleSemanticVersion version)
    {
        version = default;
        if (string.IsNullOrWhiteSpace(text))
        {
            return false;
        }
        string[] parts = text.Split('.');
        if (parts.Length != 3)
        {
            return false;
        }
        int[] values = new int[3];
        for (int index = 0; index < parts.Length; index++)
        {
            if (parts[index].Length == 0
                || !parts[index].All(char.IsAsciiDigit)
                || !int.TryParse(parts[index], NumberStyles.None, CultureInfo.InvariantCulture, out values[index]))
            {
                return false;
            }
        }
        version = new ModuleSemanticVersion(values[0], values[1], values[2]);
        return true;
    }

    public int CompareTo(ModuleSemanticVersion other)
    {
        int major = Major.CompareTo(other.Major);
        if (major != 0)
        {
            return major;
        }
        int minor = Minor.CompareTo(other.Minor);
        return minor != 0 ? minor : Patch.CompareTo(other.Patch);
    }

    public override string ToString() => $"{Major}.{Minor}.{Patch}";
}

internal enum ModuleRequirementKind
{
    Any,
    AtLeast,
    Exact,
}

/// <summary>Parsed module version constraint: `*`, `&gt;=x.y.z`, or `==x.y.z`.</summary>
internal readonly record struct ModuleVersionRequirement(
    ModuleRequirementKind Kind,
    ModuleSemanticVersion Version)
{
    public static bool TryParse(string? text, out ModuleVersionRequirement requirement)
    {
        requirement = default;
        string value = text?.Trim() ?? string.Empty;
        if (value == "*")
        {
            requirement = new ModuleVersionRequirement(ModuleRequirementKind.Any, default);
            return true;
        }
        if (value.StartsWith(">=", StringComparison.Ordinal))
        {
            if (!ModuleSemanticVersion.TryParse(value[2..], out ModuleSemanticVersion minimum))
            {
                return false;
            }
            requirement = new ModuleVersionRequirement(ModuleRequirementKind.AtLeast, minimum);
            return true;
        }
        if (value.StartsWith("==", StringComparison.Ordinal))
        {
            if (!ModuleSemanticVersion.TryParse(value[2..], out ModuleSemanticVersion exact))
            {
                return false;
            }
            requirement = new ModuleVersionRequirement(ModuleRequirementKind.Exact, exact);
            return true;
        }
        if (ModuleSemanticVersion.TryParse(value, out ModuleSemanticVersion bare))
        {
            requirement = new ModuleVersionRequirement(ModuleRequirementKind.Exact, bare);
            return true;
        }
        return false;
    }

    public bool Matches(ModuleSemanticVersion candidate) => Kind switch
    {
        ModuleRequirementKind.Any => true,
        ModuleRequirementKind.AtLeast => candidate.CompareTo(Version) >= 0,
        ModuleRequirementKind.Exact => candidate == Version,
        _ => false,
    };

    public override string ToString() => Kind switch
    {
        ModuleRequirementKind.Any => "*",
        ModuleRequirementKind.AtLeast => $">={Version}",
        ModuleRequirementKind.Exact => $"=={Version}",
        _ => "*",
    };
}
