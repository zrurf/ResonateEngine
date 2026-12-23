using System.Globalization;

namespace Resonate.Builder;

/// <summary>Well-known identifiers and blackboard keys for the built-in asset cook task.</summary>
public static class AssetCookTask
{
    public const string Uri = "task://assets/cook_assets";
    public const string PipelineId = "cook_assets";

    public const string ProjectKey = "project";
    public const string ManifestKey = "manifest";
    public const string OutputKey = "out";
    public const string CacheDirectoryKey = "cache_dir";
    public const string ContentDirectoryKey = "content_dir";
    public const string CatalogPathKey = "catalog_path";
    public const string WorkerKey = "worker";
    public const string NoCacheKey = "no_cache";
    public const string TimeoutKey = "timeout";
    public const string JobFilterKey = "job_filter";
    public const string EmbeddedOnlyKey = "embedded_only";

    public const string ReportKey = "asset.cook.report";
    internal const string RequestKey = "asset.cook.request";
}

internal sealed record AssetCookPipelineRequest(
    string ProjectRoot,
    string ManifestPath,
    AssetCookOptions Options);

/// <summary>Built-in Pipeline/Pass graph for the Builder asset cook task.</summary>
internal static class AssetCookPipeline
{
    private static readonly string[] ConfigKeys =
    [
        AssetCookTask.ProjectKey,
        AssetCookTask.ManifestKey,
        AssetCookTask.OutputKey,
        AssetCookTask.CacheDirectoryKey,
        AssetCookTask.ContentDirectoryKey,
        AssetCookTask.CatalogPathKey,
        AssetCookTask.WorkerKey,
        AssetCookTask.NoCacheKey,
        AssetCookTask.TimeoutKey,
        AssetCookTask.JobFilterKey,
        AssetCookTask.EmbeddedOnlyKey,
    ];

    public static Pipeline Create(Action<AssetCookProgress>? progress)
    {
        DelegatePass planPass = new(
            "plan_assets",
            PassScope.Global,
            ConfigKeys,
            [AssetCookTask.RequestKey],
            [],
            (context, cancellationToken) =>
            {
                cancellationToken.ThrowIfCancellationRequested();
                AssetCookPipelineRequest request = BuildRequest(context.Blackboard);
                context.Blackboard.Set(AssetCookTask.RequestKey, request);
                return ValueTask.CompletedTask;
            });
        DelegatePass cookPass = new(
            "cook_assets",
            PassScope.Global,
            [AssetCookTask.RequestKey],
            [AssetCookTask.ReportKey],
            ["plan_assets"],
            (context, cancellationToken) =>
                ExecuteCookPassAsync(context, cancellationToken, progress));
        return Pipeline.Create(AssetCookTask.PipelineId, [planPass, cookPass]);
    }

    public static BuilderTask CreateTask(ResourceUri? uri = null)
    {
        ConfigSchema schema = new ConfigSchema()
            .Add(
                AssetCookTask.ProjectKey,
                ConfigFieldType.String,
                defaultValue: ".",
                description: "Project root directory")
            .Add(
                AssetCookTask.ManifestKey,
                ConfigFieldType.String,
                required: true,
                description: "Asset cook manifest path relative to the project root")
            .Add(
                AssetCookTask.OutputKey,
                ConfigFieldType.String,
                description: "Cooked output directory")
            .Add(
                AssetCookTask.CacheDirectoryKey,
                ConfigFieldType.String,
                description: "Cooked asset cache directory")
            .Add(
                AssetCookTask.ContentDirectoryKey,
                ConfigFieldType.String,
                description: "Content root directory containing blobs/")
            .Add(
                AssetCookTask.CatalogPathKey,
                ConfigFieldType.String,
                description: "Explicit catalog output path (<name>.rscat)")
            .Add(
                AssetCookTask.WorkerKey,
                ConfigFieldType.String,
                description: "resonate-cook worker executable")
            .Add(
                AssetCookTask.NoCacheKey,
                ConfigFieldType.Boolean,
                defaultValue: "false",
                description: "Disable cooked asset cache reads and writes")
            .Add(
                AssetCookTask.TimeoutKey,
                ConfigFieldType.Integer,
                minimum: 1,
                description: "Worker command timeout in seconds")
            .Add(
                AssetCookTask.JobFilterKey,
                ConfigFieldType.String,
                description: "Comma-separated job ids to cook (plus dependencies)")
            .Add(
                AssetCookTask.EmbeddedOnlyKey,
                ConfigFieldType.Boolean,
                defaultValue: "false",
                description: "Cook only jobs marked \"embedded\": true");
        return new BuilderTask(
            uri ?? ResourceUri.Parse(AssetCookTask.Uri),
            Create(progress: null),
            configSchema: schema);
    }

    private static AssetCookPipelineRequest BuildRequest(PassBlackboard blackboard)
    {
        string projectRoot = OptionalString(blackboard, AssetCookTask.ProjectKey) ?? ".";
        if (string.IsNullOrWhiteSpace(projectRoot))
        {
            throw new BuilderException(
                "asset-cook.config",
                "asset cook task project must not be empty");
        }
        string manifestPath = OptionalString(blackboard, AssetCookTask.ManifestKey)
            ?? throw new BuilderException(
                "asset-cook.manifest-path",
                "asset cook task requires 'manifest' configuration");
        string? output = OptionalString(blackboard, AssetCookTask.OutputKey);
        string? cache = OptionalString(blackboard, AssetCookTask.CacheDirectoryKey);
        string? content = OptionalString(blackboard, AssetCookTask.ContentDirectoryKey);
        string? catalog = OptionalString(blackboard, AssetCookTask.CatalogPathKey);
        string worker = OptionalString(blackboard, AssetCookTask.WorkerKey) ?? "resonate-cook";
        bool enableCache = true;
        string? noCacheText = OptionalString(blackboard, AssetCookTask.NoCacheKey);
        if (noCacheText is not null && !bool.TryParse(noCacheText, out enableCache))
        {
            throw new BuilderException(
                "asset-cook.config",
                $"asset cook task 'no_cache' must be a boolean, got '{noCacheText}'");
        }
        if (noCacheText is not null)
        {
            enableCache = !enableCache;
        }
        TimeSpan? timeout = null;
        string? timeoutText = OptionalString(blackboard, AssetCookTask.TimeoutKey);
        if (timeoutText is not null)
        {
            if (!int.TryParse(
                    timeoutText,
                    NumberStyles.None,
                    CultureInfo.InvariantCulture,
                    out int seconds)
                || seconds <= 0)
            {
                throw new BuilderException(
                    "asset-cook.config",
                    $"asset cook task 'timeout' must be a positive integer, got '{timeoutText}'");
            }
            timeout = TimeSpan.FromSeconds(seconds);
        }
        AssetCookOptions options = new()
        {
            OutputDirectory = string.IsNullOrWhiteSpace(output) ? null : output,
            CacheDirectory = string.IsNullOrWhiteSpace(cache) ? null : cache,
            ContentDirectory = string.IsNullOrWhiteSpace(content) ? null : content,
            CatalogPath = string.IsNullOrWhiteSpace(catalog) ? null : catalog,
            EnableCache = enableCache,
            WorkerExecutable = worker,
            CommandTimeout = timeout,
            JobFilter = ParseJobFilter(blackboard),
            EmbeddedOnly = ParseEmbeddedOnly(blackboard),
        };
        return new AssetCookPipelineRequest(projectRoot, manifestPath, options);
    }

    private static IReadOnlySet<string>? ParseJobFilter(PassBlackboard blackboard)
    {
        string? text = OptionalString(blackboard, AssetCookTask.JobFilterKey);
        if (string.IsNullOrWhiteSpace(text))
        {
            return null;
        }
        HashSet<string> ids = text
            .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .ToHashSet(StringComparer.Ordinal);
        return ids.Count == 0 ? null : ids;
    }

    private static bool ParseEmbeddedOnly(PassBlackboard blackboard)
    {
        string? text = OptionalString(blackboard, AssetCookTask.EmbeddedOnlyKey);
        if (text is null)
        {
            return false;
        }
        if (!bool.TryParse(text, out bool value))
        {
            throw new BuilderException(
                "asset-cook.config",
                $"asset cook task 'embedded_only' must be a boolean, got '{text}'");
        }
        return value;
    }

    private static string? OptionalString(PassBlackboard blackboard, string key)
    {
        return blackboard.TryGet<string>(key, out string? value) ? value : null;
    }

    private static async ValueTask ExecuteCookPassAsync(
        PassContext context,
        CancellationToken cancellationToken,
        Action<AssetCookProgress>? progress)
    {
        AssetCookPipelineRequest request = context.Blackboard.Get<AssetCookPipelineRequest>(
            AssetCookTask.RequestKey);
        AssetCookReport report = await AssetCookService.CookCoreAsync(
            request.ProjectRoot,
            request.ManifestPath,
            request.Options,
            progress,
            cancellationToken).ConfigureAwait(false);
        context.Blackboard.Set(AssetCookTask.ReportKey, report);
        foreach (BuilderDiagnostic diagnostic in report.Diagnostics)
        {
            context.ReportDiagnostic(diagnostic.Code, diagnostic.Severity, diagnostic.Message);
        }
    }
}
