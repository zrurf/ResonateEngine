using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace Resonate.Builder;

/// <summary>
/// Unified Builder asset cook stage. Reads an asset cook manifest, invokes the
/// Rust cook worker for cache misses, validates worker artifacts, and caches
/// the resulting .rasset bytes by deterministic input keys.
/// </summary>
public static class AssetCookService
{
    public const int ManifestSchema = 1;
    public const string ShaderKindId = "resonate.shader";
    public const string ShaderFormatId = "resonate.shader";
    public const string MaterialKindId = "resonate.material";
    public const string MaterialFormatId = "resonate.material";
    public const string MeshKindId = "resonate.mesh";
    public const string MeshFormatId = "resonate.mesh.raw";
    public const string PngKindId = "resonate.texture2d";
    public const string PngFormatId = "resonate.image.png";
    public const string TextureFormatId = "resonate.texture2d.raw";
    public const int FormatVersion = 1;

    private const string RecipeRevision = "resonate-cook-protocol-v1";
    private static readonly Regex JobIdPattern = new(
        "^[A-Za-z0-9._-]+$",
        RegexOptions.Compiled | RegexOptions.CultureInvariant);

    private static readonly JsonSerializerOptions ManifestJsonOptions = new()
    {
        PropertyNameCaseInsensitive = true,
    };

    public static async Task<AssetCookReport> CookAsync(
        string projectRoot,
        string manifestPath,
        AssetCookOptions? options = null,
        Action<AssetCookProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        options ??= new AssetCookOptions();
        Blackboard board = new();
        board.SetGlobal(AssetCookTask.ProjectKey, projectRoot);
        board.SetGlobal(AssetCookTask.ManifestKey, manifestPath);
        if (options.OutputDirectory is not null)
        {
            board.SetGlobal(AssetCookTask.OutputKey, options.OutputDirectory);
        }
        if (options.CacheDirectory is not null)
        {
            board.SetGlobal(AssetCookTask.CacheDirectoryKey, options.CacheDirectory);
        }
        if (options.ContentDirectory is not null)
        {
            board.SetGlobal(AssetCookTask.ContentDirectoryKey, options.ContentDirectory);
        }
        if (options.CatalogPath is not null)
        {
            board.SetGlobal(AssetCookTask.CatalogPathKey, options.CatalogPath);
        }
        board.SetGlobal(AssetCookTask.WorkerKey, options.WorkerExecutable);
        board.SetGlobal(AssetCookTask.NoCacheKey, options.EnableCache ? "false" : "true");
        if (options.CommandTimeout is { } timeout)
        {
            board.SetGlobal(
                AssetCookTask.TimeoutKey,
                Math.Max(1, (long)Math.Ceiling(timeout.TotalSeconds)).ToString(
                    System.Globalization.CultureInfo.InvariantCulture));
        }
        if (options.JobFilter is { Count: > 0 })
        {
            board.SetGlobal(AssetCookTask.JobFilterKey, string.Join(',', options.JobFilter));
        }
        if (options.EmbeddedOnly)
        {
            board.SetGlobal(AssetCookTask.EmbeddedOnlyKey, "true");
        }
        PipelineReport pipelineReport = await AssetCookPipeline
            .Create(progress)
            .ExecuteAsync(board, cancellationToken);
        if (board.TryGetGlobal<AssetCookReport>(AssetCookTask.ReportKey, out AssetCookReport? report)
            && report is not null)
        {
            return report;
        }
        PassResult? failed = pipelineReport.Results.FirstOrDefault(
            result => result.Status == PassStatus.Failed);
        throw new BuilderException(
            failed?.ErrorCode ?? "asset-cook.failed",
            failed?.ErrorMessage ?? "asset cook pipeline did not produce a report");
    }

    /// <summary>Create the built-in <c>task://assets/cook_assets</c> Builder task.</summary>
    public static BuilderTask CreateTask(ResourceUri? uri = null) =>
        AssetCookPipeline.CreateTask(uri);

    /// <summary>Register the built-in asset cook task in a Builder task registry.</summary>
    public static void RegisterTask(TaskRegistry registry)
    {
        ArgumentNullException.ThrowIfNull(registry);
        registry.Register(CreateTask());
    }

    internal static async Task<AssetCookReport> CookCoreAsync(
        string projectRoot,
        string manifestPath,
        AssetCookOptions? options = null,
        Action<AssetCookProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        options ??= new AssetCookOptions();
        string projectDir = Path.GetFullPath(projectRoot);
        string projectManifestPath = Path.Combine(projectDir, ManifestFileNames.Project);
        ProjectManifest project = ManifestLoader.LoadProject(projectManifestPath);
        string root = project.RootDirectory;

        string fullManifestPath = ResolveManifestPath(root, manifestPath);
        string outputRoot = Path.GetFullPath(
            options.OutputDirectory ?? Path.Combine(root, ".build", "cooked"));
        string cacheRoot = Path.GetFullPath(
            options.CacheDirectory ?? Path.Combine(root, ".build", "cache", "cooked-assets"));
        string contentRoot = Path.GetFullPath(
            options.ContentDirectory ?? Path.Combine(outputRoot, "content"));
        string manifestStem = Path.GetFileNameWithoutExtension(fullManifestPath);
        // Canonical manifests are named "<catalog>.assets.json"; strip the marker so the
        // derived catalog stays stable ("engine.assets.json" -> "engine.rscat").
        if (manifestStem.EndsWith(".assets", StringComparison.OrdinalIgnoreCase))
        {
            manifestStem = manifestStem[..^".assets".Length];
        }
        string derivedCatalogName = string.IsNullOrWhiteSpace(manifestStem)
            ? "assets.rscat"
            : manifestStem + ".rscat";
        string catalogPath = Path.GetFullPath(
            options.CatalogPath ?? Path.Combine(contentRoot, derivedCatalogName));
        IReadOnlyList<AssetCookJobSpec> jobs = LoadManifest(
            root,
            fullManifestPath,
            outputRoot,
            options);
        FileCacheStore? cache = options.EnableCache ? new FileCacheStore(cacheRoot) : null;
        string workerExecutable = ResolveWorkerExecutable(options.WorkerExecutable, root);
        string workerFingerprint = File.Exists(workerExecutable)
            ? PackageArtifactUtilities.Sha256File(workerExecutable)
            : options.WorkerExecutable;
        string planId = Guid.NewGuid().ToString("N");
        List<AssetCookJobResult> results = [];
        int total = jobs.Count;
        int completed = 0;
        foreach (AssetCookJobSpec job in jobs)
        {
            cancellationToken.ThrowIfCancellationRequested();
            Stopwatch stopwatch = Stopwatch.StartNew();
            string cacheKey = ComputeCacheKey(job, workerFingerprint);
            AssetCookJobResult result;
            if (cache is not null
                && TryReadCached(cache, cacheKey, out byte[] cached, out CacheMetadata? metadata))
            {
                result = PublishCached(
                    job,
                    cacheKey,
                    cached,
                    metadata!,
                    outputRoot,
                    stopwatch);
            }
            else
            {
                result = await CookWithWorkerAsync(
                    root,
                    outputRoot,
                    job,
                    cache,
                    cacheKey,
                    workerExecutable,
                    planId,
                    options,
                    stopwatch,
                    cancellationToken);
            }
            results.Add(result);
            completed++;
            progress?.Invoke(new AssetCookProgress(
                completed,
                total,
                job.Id,
                result.Status,
                result.CacheHit));
        }
        List<BuilderDiagnostic> diagnostics = results
            .SelectMany(result => result.Diagnostics)
            .ToList();
        if (results.All(result => result.Succeeded))
        {
            bool blobsReady = false;
            try
            {
                await PackContentBlobsAsync(
                    root,
                    contentRoot,
                    results,
                    workerExecutable,
                    options.CommandTimeout,
                    cancellationToken);
                blobsReady = true;
            }
            catch (Exception exception) when (
                exception is BuilderException
                    or IOException
                    or UnauthorizedAccessException)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "asset-cook.blob-pack-failed",
                    DiagnosticSeverity.Error,
                    $"failed to pack cooked assets into content blobs '{contentRoot}': {exception.Message}"));
            }
            if (blobsReady)
            {
                try
                {
                    await WriteCatalogAsync(
                        root,
                        catalogPath,
                        options.CatalogGeneration,
                        jobs,
                        results,
                        workerExecutable,
                        options.CommandTimeout,
                        cancellationToken);
                }
                catch (Exception exception) when (
                    exception is BuilderException
                        or IOException
                        or UnauthorizedAccessException)
                {
                    diagnostics.Add(new BuilderDiagnostic(
                        "asset-cook.catalog-failed",
                        DiagnosticSeverity.Error,
                        $"failed to publish cooked asset catalog '{catalogPath}': {exception.Message}"));
                }
            }
        }
        return new AssetCookReport(
            project,
            fullManifestPath,
            outputRoot,
            contentRoot,
            catalogPath,
            results,
            diagnostics);
    }

    private static string ResolveManifestPath(string projectRoot, string manifestPath)
    {
        if (string.IsNullOrWhiteSpace(manifestPath))
        {
            throw new BuilderException(
                "asset-cook.manifest-path",
                "asset cook manifest path must not be empty");
        }
        return Path.GetFullPath(
            Path.IsPathRooted(manifestPath)
                ? manifestPath
                : Path.Combine(projectRoot, manifestPath));
    }

    private static IReadOnlyList<AssetCookJobSpec> LoadManifest(
        string projectRoot,
        string manifestPath,
        string outputRoot,
        AssetCookOptions options)
    {
        if (!File.Exists(manifestPath))
        {
            throw new BuilderException(
                "asset-cook.manifest-missing",
                $"asset cook manifest '{manifestPath}' does not exist");
        }
        ManifestFile? document;
        try
        {
            string json = File.ReadAllText(manifestPath);
            document = JsonSerializer.Deserialize<ManifestFile>(json, ManifestJsonOptions);
        }
        catch (Exception exception) when (
            exception is IOException
                or UnauthorizedAccessException
                or JsonException)
        {
            throw new BuilderException(
                "asset-cook.manifest-invalid",
                $"failed to read asset cook manifest '{manifestPath}': {exception.Message}",
                exception);
        }
        if (document is null)
        {
            throw new BuilderException(
                "asset-cook.manifest-invalid",
                $"asset cook manifest '{manifestPath}' decoded to null");
        }
        if (document.Schema != ManifestSchema)
        {
            throw new BuilderException(
                "asset-cook.manifest-schema",
                $"unsupported asset cook manifest schema {document.Schema}; expected {ManifestSchema}");
        }
        if (document.Jobs is null || document.Jobs.Count == 0)
        {
            throw new BuilderException(
                "asset-cook.manifest-empty",
                $"asset cook manifest '{manifestPath}' must declare at least one job");
        }
        HashSet<string> ids = new(StringComparer.Ordinal);
        HashSet<string> outputs = new(StringComparer.OrdinalIgnoreCase);
        List<AssetCookJobSpec> jobs = [];
        List<(AssetCookJobSpec Spec, List<string> Dependencies)> pendingDependencies = [];
        foreach (ManifestJob job in document.Jobs)
        {
            string id = RequireText(job.Id, "job.id", manifestPath);
            if (!JobIdPattern.IsMatch(id))
            {
                throw new BuilderException(
                    "asset-cook.job-id-invalid",
                    $"asset cook job id '{id}' must match [A-Za-z0-9._-]+");
            }
            if (!ids.Add(id))
            {
                throw new BuilderException(
                    "asset-cook.job-duplicate",
                    $"asset cook job id '{id}' is declared more than once");
            }
            string typeText = RequireText(job.Type, "job.type", manifestPath).ToLowerInvariant();
            AssetCookJobType type;
            string kindId;
            string formatId;
            switch (typeText)
            {
                case "shader":
                    type = AssetCookJobType.Shader;
                    kindId = ShaderKindId;
                    formatId = ShaderFormatId;
                    break;
                case "material":
                    type = AssetCookJobType.Material;
                    kindId = MaterialKindId;
                    formatId = MaterialFormatId;
                    break;
                case "mesh":
                    type = AssetCookJobType.Mesh;
                    kindId = MeshKindId;
                    formatId = MeshFormatId;
                    break;
                case "png":
                    type = AssetCookJobType.Png;
                    kindId = PngKindId;
                    formatId = PngFormatId;
                    break;
                case "texture":
                    type = AssetCookJobType.Texture;
                    kindId = PngKindId;
                    formatId = TextureFormatId;
                    break;
                default:
                    throw new BuilderException(
                        "asset-cook.job-type",
                        $"asset cook job '{id}' has unsupported type '{typeText}'; expected shader, material, mesh, png, or texture");
            }
            string sourceRelative = NormalizeRelativePath(
                RequireText(job.Source, "job.source", manifestPath),
                "asset-cook.source-invalid",
                $"job '{id}' source");
            string sourceFull = ResolveInsideRoot(
                projectRoot,
                sourceRelative,
                "asset-cook.source-outside-root",
                $"job '{id}' source");
            if (!File.Exists(sourceFull))
            {
                throw new BuilderException(
                    "asset-cook.source-missing",
                    $"asset cook job '{id}' source '{sourceRelative}' does not exist");
            }
            string output = NormalizeRelativePath(
                RequireText(job.Output, "job.output", manifestPath),
                "asset-cook.output-invalid",
                $"job '{id}' output");
            string requiredExtension = type == AssetCookJobType.Png ? ".png" : ".rasset";
            if (!output.EndsWith(requiredExtension, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "asset-cook.output-extension",
                    $"asset cook job '{id}' of type '{typeText}' output '{output}' must use the {requiredExtension} extension");
            }
            if (!outputs.Add(output))
            {
                throw new BuilderException(
                    "asset-cook.output-duplicate",
                    $"asset cook output '{output}' is declared more than once");
            }
            string outputFull = ResolveInsideRoot(
                outputRoot,
                output,
                "asset-cook.output-outside-root",
                $"job '{id}' output");
            string? module = null;
            string? entry = null;
            string? stage = null;
            List<AssetCookIncludeDir> includeDirs = [];
            if (type == AssetCookJobType.Shader)
            {
                module = RequireText(job.Module, "job.module", manifestPath);
                entry = RequireText(job.Entry, "job.entry", manifestPath);
                stage = RequireText(job.Stage, "job.stage", manifestPath);
                foreach (string include in job.IncludeDirs ?? [])
                {
                    string relative = NormalizeRelativePath(
                        include,
                        "asset-cook.include-invalid",
                        $"job '{id}' include directory");
                    string full = ResolveInsideRoot(
                        projectRoot,
                        relative,
                        "asset-cook.include-outside-root",
                        $"job '{id}' include directory");
                    if (!Directory.Exists(full))
                    {
                        throw new BuilderException(
                            "asset-cook.include-missing",
                            $"asset cook job '{id}' include directory '{relative}' does not exist");
                    }
                    includeDirs.Add(new AssetCookIncludeDir(relative, full));
                }
            }
            List<string> dependencies = [];
            foreach (string dependency in job.Dependencies ?? [])
            {
                string dependencyId = dependency?.Trim() ?? string.Empty;
                if (!JobIdPattern.IsMatch(dependencyId))
                {
                    throw new BuilderException(
                        "asset-cook.job-dependency-invalid",
                        $"asset cook job '{id}' has invalid dependency id '{dependency}'");
                }
                dependencies.Add(dependencyId);
            }
            AssetCookJobSpec spec = new(
                id,
                type,
                kindId,
                formatId,
                FormatVersion,
                sourceRelative,
                sourceFull,
                output,
                outputFull,
                module,
                entry,
                stage,
                includeDirs,
                [],
                job.Embedded);
            pendingDependencies.Add((spec, dependencies));
        }
        foreach ((AssetCookJobSpec spec, List<string> dependencies) in pendingDependencies)
        {
            foreach (string dependency in dependencies)
            {
                if (!ids.Contains(dependency))
                {
                    throw new BuilderException(
                        "asset-cook.job-dependency-unknown",
                        $"asset cook job '{spec.Id}' depends on unknown job '{dependency}'");
                }
                if (string.Equals(dependency, spec.Id, StringComparison.Ordinal))
                {
                    throw new BuilderException(
                        "asset-cook.job-dependency-cycle",
                        $"asset cook job '{spec.Id}' depends on itself");
                }
            }
            jobs.Add(spec with { DependencyJobIds = dependencies.Distinct(StringComparer.Ordinal).ToList() });
        }
        ValidateDependencyCycles(jobs);
        return ApplyJobFilter(jobs, options);
    }

    /// <summary>
    /// Keep only the requested jobs and their dependency closure, preserving manifest order.
    ///
    /// An empty selection is reported so callers can skip manifests that own no embedded jobs
    /// instead of silently publishing an empty catalog.
    /// </summary>
    private static IReadOnlyList<AssetCookJobSpec> ApplyJobFilter(
        IReadOnlyList<AssetCookJobSpec> jobs,
        AssetCookOptions options)
    {
        bool hasExplicitFilter = options.JobFilter is { Count: > 0 };
        if (!options.EmbeddedOnly && !hasExplicitFilter)
        {
            return jobs;
        }
        Dictionary<string, AssetCookJobSpec> byId = jobs.ToDictionary(
            job => job.Id,
            StringComparer.Ordinal);
        HashSet<string> selected = new(StringComparer.Ordinal);
        if (options.EmbeddedOnly)
        {
            foreach (AssetCookJobSpec job in jobs)
            {
                if (job.Embedded)
                {
                    selected.Add(job.Id);
                }
            }
        }
        if (hasExplicitFilter)
        {
            // A batch filter spans manifests, so ids owned by other manifests are ignored here;
            // the batch reports a global miss when no manifest selects anything.
            foreach (string id in options.JobFilter!)
            {
                if (byId.ContainsKey(id))
                {
                    selected.Add(id);
                }
            }
        }
        if (selected.Count == 0)
        {
            throw new BuilderException(
                "asset-cook.filter-empty",
                "asset cook job filter selected no jobs; mark manifest jobs with \"embedded\": true or pass --job");
        }
        Stack<string> pending = new(selected);
        while (pending.Count != 0)
        {
            foreach (string dependency in byId[pending.Pop()].DependencyJobIds)
            {
                if (selected.Add(dependency))
                {
                    pending.Push(dependency);
                }
            }
        }
        return jobs.Where(job => selected.Contains(job.Id)).ToArray();
    }

    private static void ValidateDependencyCycles(IReadOnlyList<AssetCookJobSpec> jobs)
    {
        Dictionary<string, AssetCookJobSpec> byId = jobs.ToDictionary(
            job => job.Id,
            StringComparer.Ordinal);
        Dictionary<string, int> state = new(StringComparer.Ordinal);
        List<string> path = [];
        void Visit(AssetCookJobSpec spec)
        {
            if (state.TryGetValue(spec.Id, out int current))
            {
                if (current == 1)
                {
                    path.Add(spec.Id);
                    throw new BuilderException(
                        "asset-cook.job-dependency-cycle",
                        $"asset cook dependency cycle: {string.Join(" -> ", path)}");
                }
                return;
            }
            state[spec.Id] = 1;
            path.Add(spec.Id);
            foreach (string dependency in spec.DependencyJobIds)
            {
                Visit(byId[dependency]);
            }
            path.RemoveAt(path.Count - 1);
            state[spec.Id] = 2;
        }
        foreach (AssetCookJobSpec job in jobs)
        {
            Visit(job);
        }
    }

    private static AssetCookJobResult PublishCached(
        AssetCookJobSpec job,
        string cacheKey,
        byte[] cached,
        CacheMetadata metadata,
        string outputRoot,
        Stopwatch stopwatch)
    {
        try
        {
            PublishOutput(job.OutputFullPath, cached);
            PackageArtifact artifact = PackageArtifactUtilities.DescribeFile(
                outputRoot,
                job.OutputFullPath,
                job.Output);
            return new AssetCookJobResult(
                job.Id,
                job.Type,
                job.KindId,
                job.FormatId,
                job.FormatVersion,
                job.Output,
                AssetCookJobStatus.Succeeded,
                true,
                cacheKey,
                artifact,
                stopwatch.ElapsedMilliseconds,
                [])
            {
                AssetId = job.AssetId,
                ContentBlake3 = metadata.ContentBlake3,
            };
        }
        catch (Exception exception) when (
            exception is IOException or UnauthorizedAccessException)
        {
            BuilderDiagnostic diagnostic = new(
                "asset-cook.publish-failed",
                DiagnosticSeverity.Error,
                $"failed to publish cached output '{job.Output}': {exception.Message}",
                job.Id);
            return FailedJob(
                job,
                cacheKey,
                stopwatch,
                "asset-cook.publish-failed",
                diagnostic.Message,
                [diagnostic]);
        }
    }

    private static async Task<AssetCookJobResult> CookWithWorkerAsync(
        string projectRoot,
        string outputRoot,
        AssetCookJobSpec job,
        FileCacheStore? cache,
        string cacheKey,
        string workerExecutable,
        string planId,
        AssetCookOptions options,
        Stopwatch stopwatch,
        CancellationToken cancellationToken)
    {
        string workerCommand = job.Type switch
        {
            AssetCookJobType.Shader => "shader",
            AssetCookJobType.Material => "material",
            AssetCookJobType.Mesh => "mesh",
            AssetCookJobType.Png => "png",
            AssetCookJobType.Texture => "texture",
            _ => throw new BuilderException(
                "asset-cook.job-type",
                $"asset cook job '{job.Id}' has unsupported type {job.Type}"),
        };
        List<string> arguments = [workerCommand, job.SourceFullPath];
        if (job.Type == AssetCookJobType.Shader)
        {
            arguments.Add("--module");
            arguments.Add(job.Module!);
            arguments.Add("--entry");
            arguments.Add(job.Entry!);
            arguments.Add("--stage");
            arguments.Add(job.Stage!);
            foreach (AssetCookIncludeDir include in job.IncludeDirs)
            {
                arguments.Add("--include");
                arguments.Add(include.FullPath);
            }
        }
        arguments.AddRange(
        [
            "--out",
            job.OutputFullPath,
            "--job-id",
            job.Id,
            "--output-relative",
            job.Output,
            "--asset-uri",
            $"artifact://asset-cook/{job.Id}",
            "--plan-id",
            planId,
            "--task-id",
            job.Id,
            "--events",
        ]);
        SubprocessRunResult run;
        try
        {
            run = await SubprocessProcessRunner.RunAsync(
                new ProcessRequest(
                    workerExecutable,
                    arguments,
                    projectRoot,
                    Timeout: options.CommandTimeout),
                cancellationToken: cancellationToken);
        }
        catch (BuilderException exception)
        {
            return FailedJob(
                job,
                cacheKey,
                stopwatch,
                exception.Code,
                exception.Message,
                [new BuilderDiagnostic(exception.Code, DiagnosticSeverity.Error, exception.Message, job.Id)]);
        }
        if (!run.Succeeded)
        {
            List<BuilderDiagnostic> diagnostics = [.. run.Diagnostics];
            BuilderDiagnostic? existingError = diagnostics.FirstOrDefault(
                diagnostic => diagnostic.Severity == DiagnosticSeverity.Error);
            BuilderDiagnostic error;
            if (existingError is not null)
            {
                error = existingError;
            }
            else
            {
                string message = run.Process.StandardError.Trim();
                if (string.IsNullOrEmpty(message))
                {
                    message = $"asset cook worker exited with code {run.Process.ExitCode}";
                }
                error = new BuilderDiagnostic(
                    "asset-cook.worker-failed",
                    DiagnosticSeverity.Error,
                    message,
                    job.Id);
                diagnostics.Add(error);
            }
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, diagnostics);
        }
        SubprocessRunSummary summary;
        IReadOnlyList<PackageArtifact> artifacts;
        try
        {
            summary = run.RequireSummary();
            artifacts = SubprocessArtifactResolver.ResolveFileArtifacts(
                summary.Artifacts,
                outputRoot);
        }
        catch (BuilderException exception)
        {
            return FailedJob(
                job,
                cacheKey,
                stopwatch,
                exception.Code,
                exception.Message,
                [new BuilderDiagnostic(exception.Code, DiagnosticSeverity.Error, exception.Message, job.Id)]);
        }
        if (artifacts.Count != 1
            || !string.Equals(artifacts[0].RelativePath, job.Output, StringComparison.Ordinal))
        {
            BuilderDiagnostic error = new(
                "asset-cook.artifact-invalid",
                DiagnosticSeverity.Error,
                $"worker produced {artifacts.Count} artifacts; expected '{job.Output}'",
                job.Id);
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, [error]);
        }
        PackageArtifact artifact = artifacts[0];
        SubprocessArtifact? metadataEvent = run.Events
            .Where(item => item.Type == SubprocessEventType.Artifact)
            .Select(item => item.Artifact)
            .FirstOrDefault(item =>
                item is not null
                && string.Equals(item.RelativePath, job.Output, StringComparison.Ordinal));
        if (metadataEvent?.ContentBlake3 is not { } contentBlake3
            || contentBlake3.Length != 64
            || !contentBlake3.All(Uri.IsHexDigit))
        {
            BuilderDiagnostic error = new(
                "asset-cook.metadata-missing",
                DiagnosticSeverity.Error,
                $"worker artifact event for '{job.Output}' did not provide a valid BLAKE3 content hash",
                job.Id);
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, [error]);
        }
        if (metadataEvent.KindId is { } eventKind
            && !string.Equals(eventKind, job.KindId, StringComparison.Ordinal))
        {
            BuilderDiagnostic error = new(
                "asset-cook.kind-mismatch",
                DiagnosticSeverity.Error,
                $"worker reported kind '{eventKind}' for '{job.Output}', expected '{job.KindId}'",
                job.Id);
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, [error]);
        }
        if (metadataEvent.FormatId is { } eventFormat
            && !string.Equals(eventFormat, job.FormatId, StringComparison.Ordinal))
        {
            BuilderDiagnostic error = new(
                "asset-cook.format-mismatch",
                DiagnosticSeverity.Error,
                $"worker reported format '{eventFormat}' for '{job.Output}', expected '{job.FormatId}'",
                job.Id);
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, [error]);
        }
        if (metadataEvent.FormatVersion is { } eventVersion
            && eventVersion != job.FormatVersion)
        {
            BuilderDiagnostic error = new(
                "asset-cook.version-mismatch",
                DiagnosticSeverity.Error,
                $"worker reported format version {eventVersion} for '{job.Output}', expected {job.FormatVersion}",
                job.Id);
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, [error]);
        }
        contentBlake3 = contentBlake3.ToLowerInvariant();
        try
        {
            byte[] bytes = File.ReadAllBytes(artifact.FullPath);
            cache?.Write(cacheKey, bytes);
            if (cache is not null)
            {
                cache.Write(
                    CacheMetadataKey(cacheKey),
                    JsonSerializer.SerializeToUtf8Bytes(
                        new CacheMetadata(artifact.Sha256, contentBlake3)));
            }
        }
        catch (Exception exception) when (
            exception is IOException or UnauthorizedAccessException)
        {
            BuilderDiagnostic error = new(
                "asset-cook.cache-failed",
                DiagnosticSeverity.Error,
                $"failed to cache or publish '{job.Output}': {exception.Message}",
                job.Id);
            return FailedJob(job, cacheKey, stopwatch, error.Code, error.Message, [error]);
        }
        return new AssetCookJobResult(
            job.Id,
            job.Type,
            job.KindId,
            job.FormatId,
            job.FormatVersion,
            job.Output,
            AssetCookJobStatus.Succeeded,
            false,
            cacheKey,
            artifact,
            stopwatch.ElapsedMilliseconds,
            run.Diagnostics)
        {
            AssetId = job.AssetId,
            ContentBlake3 = contentBlake3,
        };
    }

    private static AssetCookJobResult FailedJob(
        AssetCookJobSpec job,
        string cacheKey,
        Stopwatch stopwatch,
        string code,
        string message,
        IReadOnlyList<BuilderDiagnostic> diagnostics) =>
        new(
            job.Id,
            job.Type,
            job.KindId,
            job.FormatId,
            job.FormatVersion,
            job.Output,
            AssetCookJobStatus.Failed,
            false,
            cacheKey,
            null,
            stopwatch.ElapsedMilliseconds,
            diagnostics,
            code,
            message)
        {
            AssetId = job.AssetId,
        };

    private static string ComputeCacheKey(AssetCookJobSpec job, string workerFingerprint)
    {
        string sourceHash = ComputeSourceFingerprint(job);
        string includesHash = ComputeIncludeDirsHash(job.IncludeDirs);
        return FileCacheStore.ComputeKey(
            "asset-cook",
            RecipeRevision,
            workerFingerprint,
            job.KindId,
            job.FormatId,
            job.FormatVersion.ToString(System.Globalization.CultureInfo.InvariantCulture),
            job.SourceRelative,
            sourceHash,
            job.Module ?? string.Empty,
            job.Entry ?? string.Empty,
            job.Stage ?? string.Empty,
            includesHash);
    }

    private static string ComputeSourceFingerprint(AssetCookJobSpec job)
    {
        if (job.Type != AssetCookJobType.Texture)
        {
            return PackageArtifactUtilities.Sha256File(job.SourceFullPath);
        }
        byte[] sourceBytes = File.ReadAllBytes(job.SourceFullPath);
        using SHA256 hash = SHA256.Create();
        hash.TransformBlock(sourceBytes, 0, sourceBytes.Length, null, 0);
        try
        {
            using JsonDocument document = JsonDocument.Parse(sourceBytes);
            if (document.RootElement.ValueKind == JsonValueKind.Object
                && document.RootElement.TryGetProperty("pixels", out JsonElement pixels)
                && pixels.ValueKind == JsonValueKind.String)
            {
                string relative = pixels.GetString() ?? string.Empty;
                string? directory = Path.GetDirectoryName(job.SourceFullPath);
                string pixelPath = Path.GetFullPath(
                    Path.Combine(directory ?? job.SourceFullPath, relative));
                if (File.Exists(pixelPath))
                {
                    byte[] pixelBytes = File.ReadAllBytes(pixelPath);
                    hash.TransformBlock(pixelBytes, 0, pixelBytes.Length, null, 0);
                }
            }
        }
        catch (JsonException)
        {
        }
        hash.TransformFinalBlock([], 0, 0);
        return Convert.ToHexString(hash.Hash ?? []).ToLowerInvariant();
    }

    private static string ComputeIncludeDirsHash(IReadOnlyList<AssetCookIncludeDir> includeDirs)
    {
        if (includeDirs.Count == 0)
        {
            return string.Empty;
        }
        StringBuilder builder = new();
        EnumerationOptions enumeration = new()
        {
            RecurseSubdirectories = true,
            IgnoreInaccessible = true,
            AttributesToSkip = FileAttributes.ReparsePoint,
        };
        foreach (AssetCookIncludeDir include in includeDirs)
        {
            builder.Append("dir\t").Append(include.Relative).Append('\n');
            List<string> files = Directory.EnumerateFiles(include.FullPath, "*", enumeration)
                .OrderBy(path => path, StringComparer.Ordinal)
                .ToList();
            foreach (string file in files)
            {
                string relative = PackageArtifactUtilities.NormalizeRelativePath(
                    Path.GetRelativePath(include.FullPath, file));
                builder.Append("file\t")
                    .Append(relative)
                    .Append('\t')
                    .Append(new FileInfo(file).Length)
                    .Append('\t')
                    .Append(PackageArtifactUtilities.Sha256File(file))
                    .Append('\n');
            }
        }
        return PackageArtifactUtilities.Sha256Hex(Encoding.UTF8.GetBytes(builder.ToString()));
    }

    private sealed record CacheMetadata(string Sha256, string ContentBlake3);

    private static string CacheMetadataKey(string cacheKey) => cacheKey + ":meta";

    private static bool TryReadCached(
        FileCacheStore cache,
        string cacheKey,
        out byte[] cached,
        out CacheMetadata? metadata)
    {
        metadata = null;
        if (!cache.TryRead(cacheKey, out cached))
        {
            return false;
        }
        if (!cache.TryRead(CacheMetadataKey(cacheKey), out byte[] metadataBytes))
        {
            return false;
        }
        try
        {
            metadata = JsonSerializer.Deserialize<CacheMetadata>(metadataBytes, ManifestJsonOptions);
        }
        catch (JsonException)
        {
            return false;
        }
        if (metadata is null
            || metadata.ContentBlake3.Length != 64
            || !metadata.ContentBlake3.All(Uri.IsHexDigit))
        {
            return false;
        }
        string actualSha256 = Convert.ToHexString(SHA256.HashData(cached)).ToLowerInvariant();
        return string.Equals(actualSha256, metadata.Sha256, StringComparison.OrdinalIgnoreCase);
    }

    private static async Task PackContentBlobsAsync(
        string projectRoot,
        string contentRoot,
        IReadOnlyList<AssetCookJobResult> results,
        string workerExecutable,
        TimeSpan? timeout,
        CancellationToken cancellationToken)
    {
        List<Dictionary<string, object?>> files = [];
        foreach (AssetCookJobResult result in results)
        {
            if (!result.Succeeded
                || result.Artifact is null
                || result.ContentBlake3 is null)
            {
                continue;
            }
            files.Add(new Dictionary<string, object?>
            {
                ["path"] = result.Artifact.FullPath,
                ["hash"] = result.ContentBlake3.ToLowerInvariant(),
            });
        }
        if (files.Count == 0)
        {
            return;
        }
        Dictionary<string, object?> description = new()
        {
            ["files"] = files,
        };
        Directory.CreateDirectory(contentRoot);
        string temp = Path.Combine(contentRoot, $".blob-pack-{Guid.NewGuid():N}.json");
        try
        {
            File.WriteAllText(
                temp,
                JsonSerializer.Serialize(description),
                new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
            ProcessResult process = await ProcessRunner.RunAsync(
                new ProcessRequest(
                    workerExecutable,
                    ["blob-pack", "--input", temp, "--content", contentRoot, "--json"],
                    projectRoot,
                    Timeout: timeout),
                cancellationToken);
            if (!process.Succeeded)
            {
                string detail = process.StandardError.Trim();
                if (string.IsNullOrEmpty(detail))
                {
                    detail = $"worker exited with code {process.ExitCode}";
                }
                throw new BuilderException("asset-cook.blob-pack-failed", detail);
            }
        }
        finally
        {
            if (File.Exists(temp))
            {
                File.Delete(temp);
            }
        }
    }

    private static async Task WriteCatalogAsync(
        string projectRoot,
        string catalogPath,
        ulong generation,
        IReadOnlyList<AssetCookJobSpec> jobs,
        IReadOnlyList<AssetCookJobResult> results,
        string workerExecutable,
        TimeSpan? timeout,
        CancellationToken cancellationToken)
    {
        Dictionary<string, AssetCookJobSpec> jobById = jobs.ToDictionary(
            job => job.Id,
            StringComparer.Ordinal);
        List<Dictionary<string, object?>> records = [];
        foreach (AssetCookJobResult result in results)
        {
            if (!result.Succeeded
                || result.Artifact is null
                || result.ContentBlake3 is null)
            {
                continue;
            }
            AssetCookJobSpec spec = jobById[result.JobId];
            List<Dictionary<string, object?>> dependencies = spec.DependencyJobIds
                .OrderBy(id => id, StringComparer.Ordinal)
                .Select(id => new Dictionary<string, object?>
                {
                    ["asset_id"] = jobById[id].AssetId,
                    ["kind"] = "strong",
                })
                .ToList();
            records.Add(new Dictionary<string, object?>
            {
                ["id"] = spec.AssetId,
                ["kind"] = spec.KindId,
                ["format"] = spec.FormatId,
                ["format_version"] = spec.FormatVersion,
                ["size_hint"] = result.Artifact.Size,
                ["chunks"] = new[] { result.ContentBlake3 },
                ["dependencies"] = dependencies,
            });
        }
        records = records
            .OrderBy(record => (ulong)record["id"]!)
            .ToList();
        Dictionary<string, object?> description = new()
        {
            ["generation"] = generation,
            ["compatibility"] = new Dictionary<string, object?>
            {
                ["format_version"] = 1,
            },
            ["records"] = records,
        };
        string? catalogDirectory = Path.GetDirectoryName(catalogPath);
        if (!string.IsNullOrEmpty(catalogDirectory))
        {
            Directory.CreateDirectory(catalogDirectory);
        }
        else
        {
            catalogDirectory = projectRoot;
        }
        string temp = Path.Combine(catalogDirectory, $".catalog-{Guid.NewGuid():N}.json");
        try
        {
            File.WriteAllText(
                temp,
                JsonSerializer.Serialize(description),
                new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
            ProcessResult process = await ProcessRunner.RunAsync(
                new ProcessRequest(
                    workerExecutable,
                    ["catalog", "--input", temp, "--out", catalogPath, "--json"],
                    projectRoot,
                    Timeout: timeout),
                cancellationToken);
            if (!process.Succeeded)
            {
                string detail = process.StandardError.Trim();
                if (string.IsNullOrEmpty(detail))
                {
                    detail = $"worker exited with code {process.ExitCode}";
                }
                throw new BuilderException("asset-cook.catalog-failed", detail);
            }
        }
        finally
        {
            if (File.Exists(temp))
            {
                File.Delete(temp);
            }
        }
    }

    private static void PublishOutput(string path, byte[] bytes)
    {
        string? directory = Path.GetDirectoryName(path);
        if (directory is not null)
        {
            Directory.CreateDirectory(directory);
        }
        string temporary = $"{path}.{Guid.NewGuid():N}.tmp";
        try
        {
            File.WriteAllBytes(temporary, bytes);
            File.Move(temporary, path, overwrite: true);
        }
        catch
        {
            if (File.Exists(temporary))
            {
                File.Delete(temporary);
            }
            throw;
        }
    }

    private static string ResolveWorkerExecutable(string executable, string projectRoot)
    {
        if (string.IsNullOrWhiteSpace(executable))
        {
            throw new BuilderException(
                "asset-cook.worker-missing",
                "asset cook worker executable must not be empty");
        }
        bool hasDirectory = executable.IndexOfAny(
            [Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar]) >= 0;
        if (Path.IsPathRooted(executable) || hasDirectory)
        {
            string candidate = Path.GetFullPath(
                Path.IsPathRooted(executable)
                    ? executable
                    : Path.Combine(projectRoot, executable));
            return candidate;
        }
        string[] extensions = OperatingSystem.IsWindows()
            ? (Environment.GetEnvironmentVariable("PATHEXT") ?? ".EXE;.CMD;.BAT")
                .Split(';', StringSplitOptions.RemoveEmptyEntries)
            : [""];
        string? pathVariable = Environment.GetEnvironmentVariable("PATH");
        if (!string.IsNullOrEmpty(pathVariable))
        {
            foreach (string directory in pathVariable.Split(Path.PathSeparator))
            {
                if (string.IsNullOrWhiteSpace(directory))
                {
                    continue;
                }
                foreach (string extension in extensions)
                {
                    string candidate = Path.Combine(directory, executable + extension);
                    if (File.Exists(candidate))
                    {
                        return Path.GetFullPath(candidate);
                    }
                }
            }
        }
        return executable;
    }

    private static string RequireText(string? value, string field, string manifestPath)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            throw new BuilderException(
                "asset-cook.manifest-field",
                $"asset cook manifest '{manifestPath}' requires non-empty {field}");
        }
        return value.Trim();
    }

    private static string NormalizeRelativePath(string path, string code, string label)
    {
        string normalized = path.Replace('\\', '/');
        if (string.IsNullOrWhiteSpace(normalized)
            || Path.IsPathRooted(path)
            || normalized.StartsWith('/')
            || normalized.EndsWith('/'))
        {
            throw new BuilderException(code, $"{label} path '{path}' must be a safe relative path");
        }
        foreach (string segment in normalized.Split('/'))
        {
            if (segment.Length == 0 || segment is "." or ".." || segment.Contains(':'))
            {
                throw new BuilderException(code, $"{label} path '{path}' must be a safe relative path");
            }
        }
        return normalized;
    }

    private static string ResolveInsideRoot(string root, string relativePath, string code, string label)
    {
        string baseRoot = Path.GetFullPath(root);
        string full = Path.GetFullPath(
            Path.Combine(baseRoot, relativePath.Replace('/', Path.DirectorySeparatorChar)));
        string prefix = baseRoot.EndsWith(Path.DirectorySeparatorChar)
            ? baseRoot
            : baseRoot + Path.DirectorySeparatorChar;
        StringComparison comparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;
        if (!full.StartsWith(prefix, comparison)
            && !string.Equals(full, baseRoot, comparison))
        {
            throw new BuilderException(code, $"{label} path '{relativePath}' escapes '{baseRoot}'");
        }
        return full;
    }

    private sealed class ManifestFile
    {
        public int Schema { get; set; }
        public List<ManifestJob>? Jobs { get; set; }
    }

    private sealed class ManifestJob
    {
        public string? Id { get; set; }
        public string? Type { get; set; }
        public string? Source { get; set; }
        public string? Output { get; set; }
        public string? Module { get; set; }
        public string? Entry { get; set; }
        public string? Stage { get; set; }
        public List<string>? IncludeDirs { get; set; }
        public List<string>? Dependencies { get; set; }

        /// <summary>Include this job in the minimal built-in fallback content set.</summary>
        public bool Embedded { get; set; }
    }
}
