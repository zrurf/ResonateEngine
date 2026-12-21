namespace Resonate.Builder;

/// <summary>Cache prediction state for one package in a dry-run plan.</summary>
public enum PackagePlanCacheStatus
{
    /// <summary>Cache lookup is disabled by options or package configuration.</summary>
    Disabled,
    /// <summary>The computed cache key exists and validates in the artifact cache.</summary>
    Hit,
    /// <summary>The computed cache key is not present in the artifact cache.</summary>
    Miss,
    /// <summary>The key cannot be computed without first producing dependency artifacts or plugins.</summary>
    Deferred,
}

/// <summary>Planned cache decision for one package.</summary>
public sealed record PackagePlanCache(
    bool Enabled,
    string Strategy,
    PackagePlanCacheStatus Status,
    string? Key,
    string? Reason);

/// <summary>Planned artifact filters declared by one package.</summary>
public sealed record PackagePlanArtifacts(
    IReadOnlyList<string> Include,
    IReadOnlyList<string> Exclude);

/// <summary>One package entry in a deterministic execution plan.</summary>
public sealed record PackagePlanEntry(
    string Name,
    string Path,
    string PackageRoot,
    string ManifestPath,
    string Tool,
    string? Task,
    IReadOnlyList<string> Dependencies,
    PackagePlanCache Cache,
    PackagePlanArtifacts Artifacts);

/// <summary>Dry-run package execution plan with deterministic waves and cache predictions.</summary>
public sealed class PackageBuildPlan
{
    private readonly Dictionary<string, PackagePlanEntry> _entries;

    internal PackageBuildPlan(
        ProjectManifest project,
        string profile,
        IReadOnlyList<IReadOnlyList<string>> waves,
        IReadOnlyList<PackagePlanEntry> entries,
        IReadOnlyList<BuilderDiagnostic> diagnostics)
    {
        Project = project;
        Profile = profile;
        Waves = waves;
        Entries = entries;
        Diagnostics = diagnostics;
        _entries = entries.ToDictionary(entry => entry.Name, StringComparer.Ordinal);
    }

    public ProjectManifest Project { get; }

    public string Profile { get; }

    public IReadOnlyList<IReadOnlyList<string>> Waves { get; }

    public IReadOnlyList<string> OrderedNames => Waves.SelectMany(wave => wave).ToList();

    public IReadOnlyList<PackagePlanEntry> Entries { get; }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics { get; }

    public bool Succeeded =>
        Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);

    public PackagePlanEntry? Entry(string name) =>
        _entries.TryGetValue(name, out PackagePlanEntry? entry) ? entry : null;
}

/// <summary>Static workspace validation result shared by <c>check</c> and automation.</summary>
public sealed record PackageCheckResult(
    ProjectManifest Project,
    IReadOnlyList<IReadOnlyList<string>> Waves,
    IReadOnlyList<PackageManifest> Packages,
    IReadOnlyList<BuilderDiagnostic> Diagnostics)
{
    public bool Succeeded =>
        Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);
}
