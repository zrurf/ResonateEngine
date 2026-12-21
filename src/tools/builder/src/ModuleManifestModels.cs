using System.Text.Json;
using System.Text.Json.Serialization;

namespace Resonate.Builder;

/// <summary>Shared serialization settings and models for `module-manifest.json` (schema 1).</summary>
internal static class ModuleManifestJson
{
    public static JsonSerializerOptions Options { get; } = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        WriteIndented = true,
    };
}

internal sealed record ModuleManifestDocument(
    int Schema,
    ModuleManifestEntry Entry,
    IReadOnlyList<ModuleManifestRecord> Modules);

internal sealed record ModuleManifestEntry(
    string Kind,
    string Package,
    string Name,
    string Artifact,
    string? CrateType = null);

internal sealed record ModuleManifestRecord(
    string Id,
    string Version,
    string Package,
    string Language,
    string? Registration,
    string? CargoPackage,
    string? Crate,
    string? Project,
    ModuleManifestContributions Contributions,
    IReadOnlyList<ModuleManifestDependency> Dependencies,
    IReadOnlyList<string> Features,
    bool NoDefaultFeatures);

internal sealed record ModuleManifestContributions(
    IReadOnlyList<string> Services,
    IReadOnlyList<string> ExtensionPoints,
    IReadOnlyList<string> ExtensionContributions,
    IReadOnlyList<string> UriSchemes,
    IReadOnlyList<string> Cvars,
    IReadOnlyList<string> ConsoleCommands,
    IReadOnlyList<string> Settings,
    IReadOnlyList<string> Capabilities)
{
    public static ModuleManifestContributions FromSpec(PackageModuleContributionsSpec? spec)
    {
        if (spec is null)
        {
            return new ModuleManifestContributions([], [], [], [], [], [], [], []);
        }
        return new ModuleManifestContributions(
            Sort(spec.Services),
            Sort(spec.ExtensionPoints),
            Sort(spec.ExtensionContributions),
            Sort(spec.UriSchemes),
            Sort(spec.Cvars),
            Sort(spec.ConsoleCommands),
            Sort(spec.Settings),
            Sort(spec.Capabilities));
    }

    private static IReadOnlyList<string> Sort(IReadOnlyList<string> values) =>
        values.OrderBy(value => value, StringComparer.Ordinal).ToList();
}

internal sealed record ModuleManifestDependency(string Id, string Version, bool Optional)
{
    public static IReadOnlyList<ModuleManifestDependency> FromSpec(
        IReadOnlyList<PackageModuleDependencySpec>? dependencies)
    {
        if (dependencies is null)
        {
            return [];
        }
        return dependencies
            .OrderBy(dependency => dependency.Id, StringComparer.Ordinal)
            .Select(dependency => new ModuleManifestDependency(
                dependency.Id,
                dependency.Version,
                dependency.Optional))
            .ToList();
    }
}
