namespace Resonate.Builder;

/// <summary>Aggregate report for cooking every asset manifest owned by one project.</summary>
public sealed class AssetCookBatchReport
{
    public AssetCookBatchReport(
        string projectRoot,
        IReadOnlyList<string> manifestPaths,
        IReadOnlyList<AssetCookReport> manifests,
        IReadOnlyList<string> skippedManifests)
    {
        ProjectRoot = projectRoot;
        ManifestPaths = manifestPaths;
        Manifests = manifests;
        SkippedManifests = skippedManifests;
        Diagnostics = manifests.SelectMany(report => report.Diagnostics).ToArray();
    }

    public string ProjectRoot { get; }

    /// <summary>Manifest paths relative to <see cref="ProjectRoot"/>, in cook order.</summary>
    public IReadOnlyList<string> ManifestPaths { get; }

    public IReadOnlyList<AssetCookReport> Manifests { get; }

    /// <summary>Manifests whose job filter selected nothing, for example when embedding.</summary>
    public IReadOnlyList<string> SkippedManifests { get; }

    public IEnumerable<AssetCookJobResult> Results => Manifests.SelectMany(report => report.Results);

    public IReadOnlyList<BuilderDiagnostic> Diagnostics { get; }

    public bool Succeeded => Manifests.All(report => report.Succeeded);
}

/// <summary>
/// Cooks all project asset manifests into one shared content root.
///
/// Manifests are discovered under <c>assets/</c> so engine, sample, and editor content can
/// share blobs while keeping independent catalogs.
/// </summary>
public static class AssetCookBatchService
{
    /// <summary>Asset manifests use this suffix so discovery does not depend on directory names.</summary>
    public const string ManifestSuffix = ".assets.json";

    /// <summary>Discover manifest paths relative to <paramref name="projectRoot"/> in ordinal order.</summary>
    public static IReadOnlyList<string> DiscoverManifests(string projectRoot)
    {
        string root = Path.GetFullPath(projectRoot);
        string assetsRoot = Path.Combine(root, "assets");
        if (!Directory.Exists(assetsRoot))
        {
            return [];
        }
        return Directory
            .EnumerateFiles(assetsRoot, "*" + ManifestSuffix, SearchOption.AllDirectories)
            .Select(path => Path.GetRelativePath(root, path).Replace('\\', '/'))
            .OrderBy(path => path, StringComparer.Ordinal)
            .ToArray();
    }

    /// <summary>
    /// Cook the requested manifests, or every discovered manifest when none is given.
    ///
    /// Each manifest writes its own catalog into the shared content root; catalog names are
    /// derived by the asset cook pipeline from the manifest file name.
    /// </summary>
    public static async Task<AssetCookBatchReport> CookAllAsync(
        string projectRoot,
        IReadOnlyList<string>? manifestPaths = null,
        AssetCookOptions? options = null,
        Action<AssetCookProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        string root = Path.GetFullPath(projectRoot);
        IReadOnlyList<string> manifests = manifestPaths is { Count: > 0 }
            ? manifestPaths
            : DiscoverManifests(root);
        if (manifests.Count == 0)
        {
            throw new BuilderException(
                "asset-cook.manifests",
                $"no '{ManifestSuffix}' manifests found under '{Path.Combine(root, "assets")}'");
        }
        List<AssetCookReport> reports = new(manifests.Count);
        List<string> skipped = [];
        foreach (string manifest in manifests)
        {
            cancellationToken.ThrowIfCancellationRequested();
            try
            {
                reports.Add(await AssetCookService
                    .CookAsync(root, manifest, options, progress, cancellationToken)
                    .ConfigureAwait(false));
            }
            catch (BuilderException exception) when (
                (options is { EmbeddedOnly: true }
                    || options is { JobFilter.Count: > 0 })
                && exception.Code == "asset-cook.filter-empty")
            {
                skipped.Add(manifest);
            }
        }
        if (options is { JobFilter.Count: > 0 } && reports.Count == 0)
        {
            throw new BuilderException(
                "asset-cook.filter-unknown",
                $"asset cook job filter references unknown job '{string.Join("', '", options.JobFilter)}'");
        }
        return new AssetCookBatchReport(root, manifests, reports, skipped);
    }
}
