namespace Resonate.Builder;

/// <summary>Supported cooked asset kinds in the initial Builder asset cook path.</summary>
public enum AssetCookJobType
{
    Shader,
    Material,
    Mesh,
    Png,
    Texture,
}

public enum AssetCookJobStatus
{
    Succeeded,
    Failed,
}

/// <summary>Options controlling the Builder asset cook stage.</summary>
public sealed record AssetCookOptions
{
    public string? OutputDirectory { get; init; }
    public string? CacheDirectory { get; init; }
    public string? ContentDirectory { get; init; }
    public string? CatalogPath { get; init; }
    public bool EnableCache { get; init; } = true;
    public string WorkerExecutable { get; init; } = "resonate-cook";
    public TimeSpan? CommandTimeout { get; init; }
    public ulong CatalogGeneration { get; init; } = 1;

    /// <summary>Cook only these job ids plus their dependency closure; null cooks every job.</summary>
    public IReadOnlySet<string>? JobFilter { get; init; }

    /// <summary>Cook only manifest jobs marked with <c>"embedded": true</c>.</summary>
    public bool EmbeddedOnly { get; init; }
}

/// <summary>Progress notification emitted after one asset cook job finishes.</summary>
public sealed record AssetCookProgress(
    int Completed,
    int Total,
    string JobId,
    AssetCookJobStatus Status,
    bool CacheHit);

/// <summary>Result of cooking one manifest job into a .rasset artifact.</summary>
public sealed record AssetCookJobResult(
    string JobId,
    AssetCookJobType Type,
    string KindId,
    string FormatId,
    int FormatVersion,
    string Output,
    AssetCookJobStatus Status,
    bool CacheHit,
    string CacheKey,
    PackageArtifact? Artifact,
    long DurationMilliseconds,
    IReadOnlyList<BuilderDiagnostic> Diagnostics,
    string? ErrorCode = null,
    string? ErrorMessage = null)
{
    public bool Succeeded => Status == AssetCookJobStatus.Succeeded;

    /// <summary>Stable numeric asset id assigned to this job in the cooked catalog.</summary>
    public ulong AssetId { get; init; }

    /// <summary>BLAKE3-256 of the complete published artifact bytes (hex for reporting).</summary>
    public string? ContentBlake3 { get; init; }
}

/// <summary>Aggregate report for one asset cook invocation.</summary>
public sealed class AssetCookReport
{
    public AssetCookReport(
        ProjectManifest project,
        string manifestPath,
        string outputDirectory,
        string contentDirectory,
        string catalogPath,
        IReadOnlyList<AssetCookJobResult> results,
        IReadOnlyList<BuilderDiagnostic> diagnostics)
    {
        Project = project;
        ManifestPath = manifestPath;
        OutputDirectory = outputDirectory;
        ContentDirectory = contentDirectory;
        CatalogPath = catalogPath;
        Results = results;
        Diagnostics = diagnostics;
        ByJob = results.ToDictionary(result => result.JobId, StringComparer.Ordinal);
    }

    public ProjectManifest Project { get; }

    public string ManifestPath { get; }

    public string OutputDirectory { get; }

    public string ContentDirectory { get; }

    public string CatalogPath { get; }

    public IReadOnlyList<AssetCookJobResult> Results { get; }

    public IReadOnlyDictionary<string, AssetCookJobResult> ByJob { get; }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics { get; }

    public bool Succeeded =>
        Results.All(result => result.Status == AssetCookJobStatus.Succeeded)
        && Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);
}

internal sealed record AssetCookIncludeDir(string Relative, string FullPath);

internal sealed record AssetCookJobSpec(
    string Id,
    AssetCookJobType Type,
    string KindId,
    string FormatId,
    int FormatVersion,
    string SourceRelative,
    string SourceFullPath,
    string Output,
    string OutputFullPath,
    string? Module,
    string? Entry,
    string? Stage,
    IReadOnlyList<AssetCookIncludeDir> IncludeDirs,
    IReadOnlyList<string> DependencyJobIds,
    bool Embedded)
{
    public ulong AssetId => StableAssetIds.ForJob(Id);
}

internal static class StableAssetIds
{
    public static ulong ForJob(string jobId)
    {
        byte[] hash = System.Security.Cryptography.SHA256.HashData(
            System.Text.Encoding.UTF8.GetBytes($"resonate.asset:{jobId}"));
        ulong value = System.Buffers.Binary.BinaryPrimitives.ReadUInt64LittleEndian(hash);
        return value == 0 ? 1 : value;
    }
}
