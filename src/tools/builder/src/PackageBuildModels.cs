namespace Resonate.Builder;

/// <summary>Global package build options layered over package manifest settings.</summary>
public sealed record PackageBuildOptions
{
    public string? Profile { get; init; }
    public string? Configuration { get; init; }
    public string? TargetFramework { get; init; }
    public string? Runtime { get; init; }
    public string? Platform { get; init; }
    public string? Architecture { get; init; }
    public bool EnableCache { get; init; } = true;
    public int MaxParallelism { get; init; } = Math.Max(1, Environment.ProcessorCount);
    public string? CacheDirectory { get; init; }
    public string? GeneratedDirectory { get; init; }
    public string DotnetExecutable { get; init; } = "dotnet";
    public string CargoExecutable { get; init; } = "cargo";
    public string RustcExecutable { get; init; } = "rustc";
    public TimeSpan? CommandTimeout { get; init; }
}

public enum PackageBuildStatus
{
    Succeeded,
    Failed,
    Skipped,
}

/// <summary>Live progress notification for one finalized package build.</summary>
public sealed record PackageBuildProgress(
    string Package,
    int WaveIndex,
    int WaveCount,
    int Completed,
    int Total,
    PackageBuildStatus? Status,
    bool CacheHit);

/// <summary>Result of building one package.</summary>
public sealed record PackageBuildResult(
    PackageManifest Manifest,
    PackageBuildStatus Status,
    IReadOnlyList<PackageArtifact> Artifacts,
    bool CacheHit,
    string CacheKey,
    long DurationMilliseconds,
    IReadOnlyList<BuilderDiagnostic> Diagnostics,
    string? ErrorCode = null,
    string? ErrorMessage = null)
{
    public bool Succeeded => Status == PackageBuildStatus.Succeeded;
}

/// <summary>Aggregate report for a package build invocation.</summary>
public sealed class PackageBuildReport
{
    public PackageBuildReport(
        IReadOnlyList<IReadOnlyList<string>> waves,
        IReadOnlyList<PackageBuildResult> results,
        IReadOnlyList<BuilderDiagnostic> diagnostics,
        string? profile = null)
    {
        Waves = waves;
        Results = results;
        Diagnostics = diagnostics;
        Profile = profile;
        ByPackage = results.ToDictionary(result => result.Manifest.Name, StringComparer.Ordinal);
    }

    public IReadOnlyList<IReadOnlyList<string>> Waves { get; }

    public IReadOnlyList<PackageBuildResult> Results { get; }

    public IReadOnlyDictionary<string, PackageBuildResult> ByPackage { get; }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics { get; }

    public string? Profile { get; }

    public bool Succeeded =>
        Results.All(result => result.Status == PackageBuildStatus.Succeeded)
        && Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);
}

internal sealed record PackageBuildContext(
    ProjectManifest Project,
    PackageManifest Package,
    PackageBuildOptions Options,
    string PackageRoot,
    string GeneratedRoot,
    string CacheKey,
    IReadOnlyDictionary<string, PackageBuildResult> DependencyResults,
    BuilderPluginHost? PluginHost = null);

internal sealed record PackageBuildOutput(
    IReadOnlyList<PackageArtifact> Artifacts,
    IReadOnlyList<BuilderDiagnostic> Diagnostics);
