using System.CommandLine;
using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Resonate.Builder;

/// <summary>Command-line front end over the shared Builder kernel.</summary>
public static class BuilderCli
{
    public const string CliVersion = "0.1.0";
    public const int ExitSuccess = 0;
    public const int ExitFailure = 1;
    public const int ExitUsage = 2;

    private static readonly JsonSerializerOptions JsonOptions = CreateJsonOptions();

    public static async Task<int> RunAsync(
        string[] args,
        TextWriter stdout,
        TextWriter stderr,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(args);
        ArgumentNullException.ThrowIfNull(stdout);
        ArgumentNullException.ThrowIfNull(stderr);
        string command = args.Length > 0 ? args[0] : "help";
        bool json = args.Any(argument => string.Equals(argument, "--json", StringComparison.Ordinal));
        bool events = args.Any(argument => string.Equals(argument, "--events", StringComparison.Ordinal));
        string planId = Guid.NewGuid().ToString("N");
        string taskId = command;
        object eventLock = new();
        try
        {
            BuilderCommandLine commandLine = new();
            string[] effectiveArgs = args.Length == 0
                || string.Equals(args[0], "help", StringComparison.Ordinal)
                ? ["--help"]
                : args;
            ParseResult parseResult = commandLine.Parse(effectiveArgs);
            if (parseResult.Errors.Count > 0)
            {
                throw new CliUsageException(
                    string.Join("; ", parseResult.Errors.Select(error => error.Message)));
            }
            if (parseResult.Action is not null)
            {
                return await parseResult.InvokeAsync(
                    new InvocationConfiguration
                    {
                        Output = stdout,
                        Error = stderr,
                        EnableDefaultExceptionHandler = false,
                    },
                    cancellationToken);
            }
            if (json && events)
            {
                throw new CliUsageException("options '--json' and '--events' cannot be combined");
            }
            string leaf = parseResult.CommandResult.Command.Name;
            switch (leaf)
            {
                case "check":
                {
                    CommandLineOptions options = commandLine.GetCheckCommand(parseResult);
                    return await RunCheckAsync(options, stdout, cancellationToken, planId);
                }
                case "plan":
                {
                    CommandLineOptions options = commandLine.GetPlanCommand(parseResult);
                    return await RunPlanAsync(options, stdout, cancellationToken, planId);
                }
                case "build":
                {
                    CommandLineOptions options = commandLine.GetBuildCommand(parseResult);
                    return await RunBuildAsync(options, stdout, cancellationToken, planId);
                }
                case "stats":
                case "prune":
                case "clear":
                {
                    CacheCommandLine options = commandLine.GetCacheCommand(parseResult, leaf);
                    return await RunCacheAsync(options, stdout, cancellationToken, planId);
                }
                case "verify":
                case "stage":
                {
                    BundleCommandLine options = commandLine.GetBundleCommand(parseResult, leaf);
                    return await RunBundleAsync(options, stdout, cancellationToken, planId);
                }
                case "fetch":
                {
                    DepsCommandLine options = commandLine.GetDepsCommand(parseResult, leaf);
                    return await RunDepsFetchAsync(options, stdout, cancellationToken, planId);
                }
                case "cook":
                {
                    AssetCookCommandLine options = commandLine.GetAssetCookCommand(parseResult);
                    return await RunAssetCookAsync(options, stdout, cancellationToken, planId);
                }
                case "cook-all":
                {
                    AssetCookBatchCommandLine options = commandLine.GetAssetCookAllCommand(parseResult);
                    return await RunAssetCookAllAsync(options, stdout, cancellationToken, planId);
                }
                case "embed":
                {
                    AssetEmbedCommandLine options = commandLine.GetAssetEmbedCommand(parseResult);
                    return await RunAssetEmbedAsync(options, stdout, cancellationToken, planId);
                }
                default:
                    throw new CliUsageException($"unknown command '{command}'");
            }
        }
        catch (CliUsageException exception)
        {
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = command,
                    Succeeded = false,
                    Diagnostics = new[]
                    {
                        DiagnosticJson(new BuilderDiagnostic(
                            "cli.invalid-arguments",
                            DiagnosticSeverity.Error,
                            exception.Message)),
                    },
                }));
            }
            else if (events)
            {
                WriteProtocolFailure(
                    stdout,
                    eventLock,
                    planId,
                    taskId,
                    "cli.invalid-arguments",
                    exception.Message,
                    ExitUsage);
            }
            else
            {
                await stderr.WriteLineAsync($"error[cli.invalid-arguments]: {exception.Message}");
                await stderr.WriteLineAsync("Run 'resonate-builder help' for usage.");
            }
            return ExitUsage;
        }
        catch (BuilderException exception)
        {
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = command,
                    Succeeded = false,
                    Diagnostics = new[] { DiagnosticJson(exception.ToDiagnostic()) },
                }));
            }
            else if (events)
            {
                WriteProtocolFailure(
                    stdout,
                    eventLock,
                    planId,
                    taskId,
                    exception.Code,
                    exception.Message,
                    ExitFailure);
            }
            else
            {
                await stderr.WriteLineAsync($"error[{exception.Code}]: {exception.Message}");
            }
            return ExitFailure;
        }
        catch (OperationCanceledException)
        {
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = command,
                    Succeeded = false,
                    Diagnostics = new[]
                    {
                        DiagnosticJson(new BuilderDiagnostic(
                            "cli.cancelled",
                            DiagnosticSeverity.Error,
                            "operation cancelled")),
                    },
                }));
            }
            else if (events)
            {
                WriteProtocolFailure(
                    stdout,
                    eventLock,
                    planId,
                    taskId,
                    "cli.cancelled",
                    "operation cancelled",
                    ExitFailure);
            }
            else
            {
                await stderr.WriteLineAsync("error[cli.cancelled]: operation cancelled");
            }
            return ExitFailure;
        }
        catch (Exception exception)
        {
            string message = $"{exception.GetType().Name}: {exception.Message}";
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = command,
                    Succeeded = false,
                    Diagnostics = new[]
                    {
                        DiagnosticJson(new BuilderDiagnostic(
                            "cli.unexpected-error",
                            DiagnosticSeverity.Error,
                            message)),
                    },
                }));
            }
            else if (events)
            {
                WriteProtocolFailure(
                    stdout,
                    eventLock,
                    planId,
                    taskId,
                    "cli.unexpected-error",
                    message,
                    ExitFailure);
            }
            else
            {
                await stderr.WriteLineAsync($"error[cli.unexpected-error]: {message}");
            }
            return ExitFailure;
        }
    }

    private static CacheStatistics CombineStatistics(CacheStatistics first, CacheStatistics second)
    {
        return new CacheStatistics(
            first.EntryCount + second.EntryCount,
            first.TotalBytes + second.TotalBytes);
    }

    private static CachePruneResult CombinePruneResults(
        CachePruneResult first,
        CachePruneResult second)
    {
        return new CachePruneResult(
            first.RemovedEntries + second.RemovedEntries,
            first.RemovedBytes + second.RemovedBytes,
            first.RemainingEntries + second.RemainingEntries,
            first.RemainingBytes + second.RemainingBytes);
    }

    private static async Task<int> RunBundleAsync(
        BundleCommandLine commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string action = commandLine.Action;
        string? directory = commandLine.Directory;
        string? runtimePack = commandLine.RuntimePack;
        string? managed = commandLine.Managed;
        string? destination = commandLine.Destination;
        string? rid = commandLine.Rid;
        string? tfm = commandLine.Tfm;
        string? entry = commandLine.Entry;
        string? runtimeConfig = commandLine.RuntimeConfig;
        string? content = commandLine.Content;
        bool overwrite = commandLine.Overwrite;
        bool json = commandLine.Json;
        bool events = commandLine.Events;
        string taskId = $"bundle.{action}";
        object eventLock = new();
        cancellationToken.ThrowIfCancellationRequested();
        if (action == "verify")
        {
            if (string.IsNullOrWhiteSpace(directory))
            {
                throw new CliUsageException("bundle verify requires --directory <dir>");
            }
            string root = Path.GetFullPath(directory);
            if (events)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Started(planId, taskId, $"bundle verify {root}"));
            }
            AppBundleManifest manifest = AppBundleVerifier.ReadManifest(root);
            AppBundleVerification verification = AppBundleVerifier.Verify(root);
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = taskId,
                    Succeeded = true,
                    Directory = root,
                    manifest.Rid,
                    manifest.Tfm,
                    manifest.EntryAssembly,
                    verification.FileCount,
                    verification.TotalBytes,
                }));
            }
            else if (events)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Completed(
                        true,
                        ExitSuccess,
                        planId: planId,
                        taskId: taskId,
                        message: $"files={verification.FileCount}, bytes={verification.TotalBytes}"));
            }
            else
            {
                await stdout.WriteLineAsync($"Bundle OK: {root}");
                await stdout.WriteLineAsync($"Runtime: {manifest.Rid} / {manifest.Tfm}");
                await stdout.WriteLineAsync($"Entry: {manifest.EntryAssembly}");
                await stdout.WriteLineAsync($"Files: {verification.FileCount}");
                await stdout.WriteLineAsync($"Bytes: {verification.TotalBytes}");
            }
            return ExitSuccess;
        }
        if (string.IsNullOrWhiteSpace(runtimePack))
        {
            throw new CliUsageException("bundle stage requires --runtime-pack <dir>");
        }
        if (string.IsNullOrWhiteSpace(managed))
        {
            throw new CliUsageException("bundle stage requires --managed <dir>");
        }
        if (string.IsNullOrWhiteSpace(destination))
        {
            throw new CliUsageException("bundle stage requires --destination <dir>");
        }
        if (string.IsNullOrWhiteSpace(rid))
        {
            throw new CliUsageException("bundle stage requires --rid <rid>");
        }
        if (string.IsNullOrWhiteSpace(tfm))
        {
            throw new CliUsageException("bundle stage requires --tfm <tfm>");
        }
        if (string.IsNullOrWhiteSpace(entry))
        {
            throw new CliUsageException("bundle stage requires --entry <assembly>");
        }
        string destinationRoot = Path.GetFullPath(destination);
        if (events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, taskId, $"bundle stage {destinationRoot}"));
        }
        AppBundleManifest staged = AppBundleStager.Stage(new AppBundleOptions
        {
            RuntimePackRoot = runtimePack,
            Rid = rid,
            Tfm = tfm,
            ManagedAppDirectory = managed,
            DestinationDirectory = destinationRoot,
            EntryAssembly = entry,
            RuntimeConfig = runtimeConfig,
            ContentDirectory = content,
            Overwrite = overwrite,
        });
        int fileCount = staged.Files.Count;
        long totalBytes = staged.Files.Sum(file => file.Size);
        if (json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = taskId,
                Succeeded = true,
                Directory = destinationRoot,
                staged.Rid,
                staged.Tfm,
                staged.EntryAssembly,
                staged.RuntimeConfig,
                FileCount = fileCount,
                TotalBytes = totalBytes,
            }));
        }
        else if (events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    true,
                    ExitSuccess,
                    planId: planId,
                    taskId: taskId,
                    message: $"files={fileCount}, bytes={totalBytes}"));
        }
        else
        {
            await stdout.WriteLineAsync($"Bundle staged: {destinationRoot}");
            await stdout.WriteLineAsync($"Runtime: {staged.Rid} / {staged.Tfm}");
            await stdout.WriteLineAsync($"Entry: {staged.EntryAssembly}");
            await stdout.WriteLineAsync($"Files: {fileCount}");
            await stdout.WriteLineAsync($"Bytes: {totalBytes}");
        }
        return ExitSuccess;
    }

    private static async Task<int> RunAssetCookAsync(
        AssetCookCommandLine commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        string taskId = "assets.cook";
        object eventLock = new();
        Stopwatch? stopwatch = null;
        if (commandLine.Events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, taskId, $"assets cook {projectRoot}"));
            stopwatch = Stopwatch.StartNew();
        }
        AssetCookOptions options = new()
        {
            OutputDirectory = commandLine.OutputDirectory,
            CacheDirectory = commandLine.CacheDirectory,
            ContentDirectory = commandLine.ContentDirectory,
            CatalogPath = commandLine.CatalogPath,
            EnableCache = !commandLine.NoCache,
            WorkerExecutable = commandLine.Worker ?? "resonate-cook",
            CommandTimeout = commandLine.Timeout is null
                ? null
                : TimeSpan.FromSeconds(ParsePositiveInt(commandLine.Timeout, "--timeout")),
        };
        AssetCookReport report = await AssetCookService.CookAsync(
            projectRoot,
            commandLine.Manifest,
            options,
            progress =>
            {
                if (!commandLine.Events)
                {
                    return;
                }
                string status = progress.Status.ToString().ToLowerInvariant();
                string cache = progress.CacheHit ? " cache" : string.Empty;
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Progress(
                        progress.Completed,
                        progress.Total,
                        $"{progress.JobId} {status}{cache}",
                        planId,
                        taskId));
            },
            cancellationToken);
        int succeeded = report.Results.Count(result => result.Succeeded);
        int failed = report.Results.Count(result => !result.Succeeded);
        int cacheHits = report.Results.Count(result => result.CacheHit);
        if (commandLine.Events)
        {
            foreach (BuilderDiagnostic diagnostic in report.Diagnostics)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.FromDiagnostic(diagnostic, planId, taskId));
            }
            foreach (AssetCookJobResult result in report.Results)
            {
                if (result.Artifact is { } artifact)
                {
                    WriteProtocolEvent(
                        stdout,
                        eventLock,
                        SubprocessEvent.FromArtifact(
                            new SubprocessArtifact(
                                $"artifact://asset-cook/{result.JobId}",
                                artifact.RelativePath,
                                artifact.Size,
                                artifact.Sha256,
                                result.ContentBlake3,
                                result.KindId,
                                result.FormatId,
                                result.FormatVersion),
                            planId,
                            taskId));
                }
            }
            int exitCode = report.Succeeded ? ExitSuccess : ExitFailure;
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    report.Succeeded,
                    exitCode,
                    stopwatch?.ElapsedMilliseconds,
                    planId,
                    taskId,
                    $"{succeeded} succeeded, {failed} failed, {cacheHits} cache hits"));
            return exitCode;
        }
        if (commandLine.Json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = taskId,
                Succeeded = report.Succeeded,
                Project = ProjectJson(report.Project, report.Project.DefaultProfile ?? "dev"),
                ManifestPath = report.ManifestPath,
                OutputDirectory = report.OutputDirectory,
                ContentDirectory = report.ContentDirectory,
                CatalogPath = report.CatalogPath,
                Summary = new
                {
                    Total = report.Results.Count,
                    Succeeded = succeeded,
                    Failed = failed,
                    CacheHits = cacheHits,
                },
                Jobs = report.Results.Select(result => new
                {
                    result.JobId,
                    Type = result.Type.ToString().ToLowerInvariant(),
                    result.KindId,
                    result.FormatId,
                    result.FormatVersion,
                    result.Output,
                    result.Status,
                    result.CacheHit,
                    result.CacheKey,
                    result.AssetId,
                    result.ContentBlake3,
                    result.DurationMilliseconds,
                    result.ErrorCode,
                    result.ErrorMessage,
                    Artifacts = result.Artifact is { } artifact
                        ? new object[]
                        {
                            new
                            {
                                Path = artifact.RelativePath,
                                artifact.Size,
                                artifact.Sha256,
                            },
                        }
                        : Array.Empty<object>(),
                    Diagnostics = result.Diagnostics.Select(DiagnosticJson),
                }),
                Diagnostics = report.Diagnostics.Select(DiagnosticJson),
            }));
        }
        else
        {
            await stdout.WriteLineAsync(
                $"Asset cook {(report.Succeeded ? "succeeded" : "failed")}: {succeeded} succeeded, {failed} failed, {cacheHits} cache hits");
            await stdout.WriteLineAsync($"Manifest: {report.ManifestPath}");
            await stdout.WriteLineAsync($"Output: {report.OutputDirectory}");
            await stdout.WriteLineAsync($"Content: {report.ContentDirectory}");
            await stdout.WriteLineAsync(
                $"Catalog: {report.CatalogPath} ({(File.Exists(report.CatalogPath) ? "present" : "missing")})");
            foreach (AssetCookJobResult result in report.Results)
            {
                string state = result.Succeeded
                    ? (result.CacheHit ? "cache-hit" : "ok")
                    : "failed";
                string output = result.Artifact is { } artifact
                    ? $"{artifact.RelativePath} ({artifact.Size} bytes)"
                    : result.Output;
                await stdout.WriteLineAsync(
                    $"  [{state}] {result.JobId} id={result.AssetId} kind={result.KindId} format={result.FormatId} v{result.FormatVersion} -> {output} ({result.DurationMilliseconds} ms)");
            }
            await WriteDiagnosticsAsync(stdout, report.Diagnostics);
        }
        return report.Succeeded ? ExitSuccess : ExitFailure;
    }

    private static async Task<int> RunAssetCookAllAsync(
        AssetCookBatchCommandLine commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        AssetCookOptions options = new()
        {
            OutputDirectory = commandLine.OutputDirectory,
            CacheDirectory = commandLine.CacheDirectory,
            ContentDirectory = commandLine.ContentDirectory,
            EnableCache = !commandLine.NoCache,
            WorkerExecutable = commandLine.Worker ?? "resonate-cook",
            CommandTimeout = commandLine.Timeout is null
                ? null
                : TimeSpan.FromSeconds(ParsePositiveInt(commandLine.Timeout, "--timeout")),
        };
        return await RunAssetCookBatchAsync(
            projectRoot,
            commandLine.Manifests,
            options,
            "assets.cook-all",
            "assets cook-all",
            commandLine.Json,
            commandLine.Events,
            stdout,
            cancellationToken,
            planId);
    }

    private static async Task<int> RunAssetEmbedAsync(
        AssetEmbedCommandLine commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        bool explicitJobs = commandLine.Jobs.Count != 0;
        AssetCookOptions options = new()
        {
            OutputDirectory = commandLine.OutputDirectory
                ?? Path.Combine(projectRoot, ".build", "embedded"),
            ContentDirectory = commandLine.ContentDirectory,
            WorkerExecutable = commandLine.Worker ?? "resonate-cook",
            CommandTimeout = commandLine.Timeout is null
                ? null
                : TimeSpan.FromSeconds(ParsePositiveInt(commandLine.Timeout, "--timeout")),
            EmbeddedOnly = !explicitJobs,
            JobFilter = explicitJobs
                ? new HashSet<string>(commandLine.Jobs, StringComparer.Ordinal)
                : null,
        };
        return await RunAssetCookBatchAsync(
            projectRoot,
            commandLine.Manifests,
            options,
            "assets.embed",
            "assets embed",
            commandLine.Json,
            commandLine.Events,
            stdout,
            cancellationToken,
            planId);
    }

    private static async Task<int> RunAssetCookBatchAsync(
        string projectRoot,
        IReadOnlyList<string> manifests,
        AssetCookOptions options,
        string taskId,
        string label,
        bool json,
        bool events,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        object eventLock = new();
        Stopwatch? stopwatch = null;
        if (events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, taskId, $"{label} {projectRoot}"));
            stopwatch = Stopwatch.StartNew();
        }
        AssetCookBatchReport report;
        try
        {
            report = await AssetCookBatchService.CookAllAsync(
                projectRoot,
                manifests,
                options,
                progress =>
                {
                    if (!events)
                    {
                        return;
                    }
                    string status = progress.Status.ToString().ToLowerInvariant();
                    string cache = progress.CacheHit ? " cache" : string.Empty;
                    WriteProtocolEvent(
                        stdout,
                        eventLock,
                        SubprocessEvent.Progress(
                            progress.Completed,
                            progress.Total,
                            $"{progress.JobId} {status}{cache}",
                            planId,
                            taskId));
                },
                cancellationToken);
        }
        catch (BuilderException exception)
        {
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = taskId,
                    Succeeded = false,
                    Diagnostics = new[]
                    {
                        new { Code = exception.Code, Severity = "error", Message = exception.Message },
                    },
                }));
            }
            else
            {
                await stdout.WriteLineAsync($"{exception.Code}: {exception.Message}");
            }
            if (events)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Completed(
                        false,
                        ExitFailure,
                        stopwatch?.ElapsedMilliseconds,
                        planId,
                        taskId,
                        exception.Message));
            }
            return ExitFailure;
        }
        int succeeded = report.Results.Count(result => result.Succeeded);
        int failed = report.Results.Count(result => !result.Succeeded);
        int cacheHits = report.Results.Count(result => result.CacheHit);
        if (events)
        {
            foreach (BuilderDiagnostic diagnostic in report.Diagnostics)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.FromDiagnostic(diagnostic, planId, taskId));
            }
            int exitCode = report.Succeeded ? ExitSuccess : ExitFailure;
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    report.Succeeded,
                    exitCode,
                    stopwatch?.ElapsedMilliseconds,
                    planId,
                    taskId,
                    $"{report.Manifests.Count} manifests, {succeeded} succeeded, {failed} failed, {cacheHits} cache hits"));
            return exitCode;
        }
        if (json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = taskId,
                Succeeded = report.Succeeded,
                Project = report.ProjectRoot,
                Summary = new
                {
                    Manifests = report.Manifests.Count,
                    Skipped = report.SkippedManifests.Count,
                    Total = report.Results.Count(),
                    Succeeded = succeeded,
                    Failed = failed,
                    CacheHits = cacheHits,
                },
                Manifests = report.Manifests.Select(manifestReport => new
                {
                    ManifestPath = manifestReport.ManifestPath,
                    CatalogPath = manifestReport.CatalogPath,
                    ContentDirectory = manifestReport.ContentDirectory,
                    manifestReport.Succeeded,
                    Jobs = manifestReport.Results.Select(result => new
                    {
                        result.JobId,
                        Type = result.Type.ToString().ToLowerInvariant(),
                        result.KindId,
                        result.FormatId,
                        result.FormatVersion,
                        result.Output,
                        result.AssetId,
                        result.CacheHit,
                        result.ErrorCode,
                        result.ErrorMessage,
                    }),
                }),
                SkippedManifests = report.SkippedManifests,
                Diagnostics = report.Diagnostics.Select(DiagnosticJson),
            }));
        }
        else
        {
            await stdout.WriteLineAsync(
                $"{label} {(report.Succeeded ? "succeeded" : "failed")}: {report.Manifests.Count} manifests, {succeeded} succeeded, {failed} failed, {cacheHits} cache hits");
            foreach (AssetCookReport manifestReport in report.Manifests)
            {
                int jobs = manifestReport.Results.Count;
                int manifestFailed = manifestReport.Results.Count(result => !result.Succeeded);
                await stdout.WriteLineAsync(
                    $"  [{(manifestReport.Succeeded ? "ok" : "failed")}] {manifestReport.ManifestPath} -> {manifestReport.CatalogPath} ({jobs} jobs, {manifestFailed} failed)");
            }
            foreach (string skipped in report.SkippedManifests)
            {
                await stdout.WriteLineAsync($"  [skipped] {skipped} (no matching jobs)");
            }
            if (report.Manifests.Count != 0)
            {
                await stdout.WriteLineAsync($"Content: {report.Manifests[0].ContentDirectory}");
            }
            await WriteDiagnosticsAsync(stdout, report.Diagnostics);
        }
        return report.Succeeded ? ExitSuccess : ExitFailure;
    }

    private static async Task<int> RunDepsFetchAsync(
        DepsCommandLine commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        string taskId = $"deps.{commandLine.Action}";
        object eventLock = new();
        cancellationToken.ThrowIfCancellationRequested();
        if (commandLine.Events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, taskId, $"deps fetch {projectRoot}"));
        }
        ThirdPartyFetchReport report = await ThirdPartyService.FetchAsync(
            projectRoot,
            new ThirdPartyFetchOptions(commandLine.Force),
            cancellationToken);
        if (commandLine.Json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = taskId,
                Succeeded = true,
                Root = report.ProjectRoot,
                Dependencies = report.Dependencies.Select(dependency => new
                {
                    dependency.Name,
                    dependency.Git,
                    dependency.Tag,
                    dependency.Commit,
                    dependency.ResolvedCommit,
                    dependency.Directory,
                    dependency.Cached,
                }),
            }));
        }
        else if (commandLine.Events)
        {
            int total = report.Dependencies.Count;
            for (int index = 0; index < total; index++)
            {
                ThirdPartyFetchResult dependency = report.Dependencies[index];
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Progress(
                        index + 1,
                        total,
                        $"{dependency.Name} {(dependency.Cached ? "cached" : "fetched")}",
                        planId,
                        taskId));
            }
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    true,
                    ExitSuccess,
                    planId: planId,
                    taskId: taskId,
                    message: $"dependencies={total}"));
        }
        else
        {
            await stdout.WriteLineAsync($"Third-party sources: {report.ProjectRoot}");
            foreach (ThirdPartyFetchResult dependency in report.Dependencies)
            {
                string selector = dependency.Tag ?? dependency.Commit ?? string.Empty;
                string state = dependency.Cached ? "cached" : "fetched";
                await stdout.WriteLineAsync(
                    $"  [{state}] {dependency.Name} ({selector}) -> {dependency.Directory} @ {dependency.ResolvedCommit}");
            }
            if (report.Dependencies.Count == 0)
            {
                await stdout.WriteLineAsync("  (none declared)");
            }
        }
        return ExitSuccess;
    }

    private static async Task<int> RunCacheAsync(
        CacheCommandLine commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string action = commandLine.Action;
        string project = commandLine.Project;
        string? cacheDirectory = commandLine.CacheDirectory;
        string? namespacePath = commandLine.NamespacePath;
        long? maxBytes = commandLine.MaxBytes;
        TimeSpan? maxAge = commandLine.MaxAge;
        bool json = commandLine.Json;
        bool events = commandLine.Events;
        string cacheRoot = cacheDirectory is not null
            ? Path.GetFullPath(cacheDirectory)
            : Path.Combine(ResolveProjectRoot(project), ".build", "cache");
        PackageArtifactCache cache = new(cacheRoot);
        CacheManager manager = new(cacheRoot);
        ResourceUri? namespaceUri = null;
        if (namespacePath is not null)
        {
            string raw = namespacePath.Contains("://", StringComparison.Ordinal)
                ? namespacePath
                : $"cache://{namespacePath.Trim('/')}";
            namespaceUri = ResourceUri.Parse(raw);
        }
        string taskId = $"cache.{action}";
        string scopeDescription = namespaceUri is null
            ? cacheRoot
            : $"{cacheRoot} namespace={namespaceUri}";
        object eventLock = new();
        cancellationToken.ThrowIfCancellationRequested();
        if (action == "stats")
        {
            if (events)
            {
                WriteProtocolEvent(stdout, eventLock, SubprocessEvent.Started(planId, taskId, $"cache stats {scopeDescription}"));
            }
            CacheStatistics statistics = namespaceUri is null
                ? CombineStatistics(cache.GetStatistics(), manager.GetStatistics())
                : manager.GetNamespaceStatistics(namespaceUri);
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = taskId,
                    Succeeded = true,
                    Root = cache.Root,
                    Namespace = namespaceUri?.ToString(),
                    Statistics = new
                    {
                        EntryCount = statistics.EntryCount,
                        TotalBytes = statistics.TotalBytes,
                    },
                }));
            }
            else if (events)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Completed(
                        true,
                        ExitSuccess,
                        planId: planId,
                        taskId: taskId,
                        message: $"entries={statistics.EntryCount}, bytes={statistics.TotalBytes}"));
            }
            else
            {
                await stdout.WriteLineAsync($"Cache root: {cache.Root}");
                if (namespaceUri is not null)
                {
                    await stdout.WriteLineAsync($"Namespace: {namespaceUri}");
                }
                await stdout.WriteLineAsync($"Entries: {statistics.EntryCount}");
                await stdout.WriteLineAsync($"Bytes: {statistics.TotalBytes}");
            }
            return ExitSuccess;
        }
        if (action == "clear")
        {
            if (events)
            {
                WriteProtocolEvent(stdout, eventLock, SubprocessEvent.Started(planId, taskId, $"cache clear {scopeDescription}"));
            }
            CachePruneResult cleared = namespaceUri is null
                ? CombinePruneResults(cache.Clear(), manager.Clear())
                : manager.ClearNamespace(namespaceUri);
            if (json)
            {
                await stdout.WriteLineAsync(Serialize(new
                {
                    Command = taskId,
                    Succeeded = true,
                    Root = cache.Root,
                    Namespace = namespaceUri?.ToString(),
                    Result = new
                    {
                        RemovedEntries = cleared.RemovedEntries,
                        RemovedBytes = cleared.RemovedBytes,
                        RemainingEntries = cleared.RemainingEntries,
                        RemainingBytes = cleared.RemainingBytes,
                    },
                }));
            }
            else if (events)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Completed(
                        true,
                        ExitSuccess,
                        planId: planId,
                        taskId: taskId,
                        message: $"removed={cleared.RemovedEntries}"));
            }
            else
            {
                await stdout.WriteLineAsync($"Cache root: {cache.Root}");
                if (namespaceUri is not null)
                {
                    await stdout.WriteLineAsync($"Namespace: {namespaceUri}");
                }
                await stdout.WriteLineAsync($"Removed: {cleared.RemovedEntries} entries ({cleared.RemovedBytes} bytes)");
            }
            return ExitSuccess;
        }
        if (maxBytes is null && maxAge is null)
        {
            throw new CliUsageException("cache prune requires --max-bytes or --max-age-days");
        }
        if (events)
        {
            WriteProtocolEvent(stdout, eventLock, SubprocessEvent.Started(planId, taskId, $"cache prune {scopeDescription}"));
        }
        CachePruneResult result = namespaceUri is null
            ? CombinePruneResults(cache.Prune(maxBytes, maxAge), manager.Prune(maxBytes, maxAge))
            : manager.PruneNamespace(namespaceUri, maxBytes, maxAge);
        if (json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = taskId,
                Succeeded = true,
                Root = cache.Root,
                Namespace = namespaceUri?.ToString(),
                Result = new
                {
                    RemovedEntries = result.RemovedEntries,
                    RemovedBytes = result.RemovedBytes,
                    RemainingEntries = result.RemainingEntries,
                    RemainingBytes = result.RemainingBytes,
                },
            }));
        }
        else if (events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    true,
                    ExitSuccess,
                    planId: planId,
                    taskId: taskId,
                    message: $"removed={result.RemovedEntries}, remaining={result.RemainingEntries}"));
        }
        else
        {
            await stdout.WriteLineAsync($"Cache root: {cache.Root}");
            if (namespaceUri is not null)
            {
                await stdout.WriteLineAsync($"Namespace: {namespaceUri}");
            }
            await stdout.WriteLineAsync($"Removed: {result.RemovedEntries} entries ({result.RemovedBytes} bytes)");
            await stdout.WriteLineAsync($"Remaining: {result.RemainingEntries} entries ({result.RemainingBytes} bytes)");
        }
        return ExitSuccess;
    }

    private static async Task<int> RunCheckAsync(
        CommandLineOptions commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        object eventLock = new();
        if (commandLine.Events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, "check", $"check {projectRoot}"));
        }
        PackageCheckResult result = PackageBuildService.Check(projectRoot, commandLine.BuildOptions);
        cancellationToken.ThrowIfCancellationRequested();
        if (commandLine.Events)
        {
            int total = result.Packages.Count;
            for (int index = 0; index < total; index++)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Progress(
                        index + 1,
                        total,
                        result.Packages[index].Name,
                        planId,
                        "check"));
            }
            foreach (BuilderDiagnostic diagnostic in result.Diagnostics)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.FromDiagnostic(diagnostic, planId, "check"));
            }
            int exitCode = result.Succeeded ? ExitSuccess : ExitFailure;
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    result.Succeeded,
                    exitCode,
                    planId: planId,
                    taskId: "check",
                    message: result.Succeeded ? "OK" : "Check failed"));
            return exitCode;
        }
        if (commandLine.Json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = "check",
                Succeeded = result.Succeeded,
                Project = ProjectJson(result.Project, result.Project.DefaultProfile ?? "dev"),
                Waves = result.Waves,
                Packages = result.Packages.Select(PackageCheckJson),
                Diagnostics = result.Diagnostics.Select(DiagnosticJson),
            }));
            return result.Succeeded ? ExitSuccess : ExitFailure;
        }
        await stdout.WriteLineAsync($"Project {result.Project.Name} ({result.Project.RootDirectory})");
        if (!string.IsNullOrEmpty(result.Project.DefaultProfile))
        {
            await stdout.WriteLineAsync($"Default profile: {result.Project.DefaultProfile}");
        }
        await stdout.WriteLineAsync($"Packages: {result.Packages.Count}");
        foreach (PackageManifest package in result.Packages)
        {
            string task = package.Build?.Task is { Length: > 0 } buildTask ? $"/{buildTask}" : string.Empty;
            string dependencies = package.Dependencies.Count == 0
                ? string.Empty
                : $" deps=[{string.Join(", ", package.Dependencies)}]";
            await stdout.WriteLineAsync(
                $"  {package.Name} ({package.Path}) {package.Build?.Tool ?? "?"}{task}{dependencies}");
        }
        await WriteWavesAsync(stdout, result.Waves);
        await WriteDiagnosticsAsync(stdout, result.Diagnostics);
        await stdout.WriteLineAsync(result.Succeeded ? "OK" : "Check failed");
        return result.Succeeded ? ExitSuccess : ExitFailure;
    }

    private static async Task<int> RunPlanAsync(
        CommandLineOptions commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        object eventLock = new();
        if (commandLine.Events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, "plan", $"plan {projectRoot}"));
        }
        PackageBuildPlan plan = await PackageBuildService.PlanAsync(
            projectRoot,
            commandLine.BuildOptions,
            cancellationToken);
        if (commandLine.Events)
        {
            int total = plan.Entries.Count;
            for (int index = 0; index < total; index++)
            {
                PackagePlanEntry entry = plan.Entries[index];
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.Progress(
                        index + 1,
                        total,
                        $"{entry.Name} cache={entry.Cache.Status.ToString().ToLowerInvariant()}",
                        planId,
                        "plan"));
            }
            foreach (BuilderDiagnostic diagnostic in plan.Diagnostics)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.FromDiagnostic(diagnostic, planId, "plan"));
            }
            int exitCode = plan.Succeeded ? ExitSuccess : ExitFailure;
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    plan.Succeeded,
                    exitCode,
                    planId: planId,
                    taskId: "plan",
                    message: plan.Succeeded ? "Plan OK" : "Plan failed"));
            return exitCode;
        }
        if (commandLine.Json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = "plan",
                Succeeded = plan.Succeeded,
                Project = ProjectJson(plan.Project, plan.Profile),
                Profile = plan.Profile,
                Waves = plan.Waves,
                Packages = plan.Entries.Select(entry => new
                {
                    entry.Name,
                    entry.Path,
                    entry.PackageRoot,
                    ManifestPath = entry.ManifestPath,
                    entry.Tool,
                    entry.Task,
                    entry.Dependencies,
                    Cache = new
                    {
                        entry.Cache.Enabled,
                        entry.Cache.Strategy,
                        Status = entry.Cache.Status,
                        entry.Cache.Key,
                        entry.Cache.Reason,
                    },
                    Artifacts = new
                    {
                        entry.Artifacts.Include,
                        entry.Artifacts.Exclude,
                    },
                }),
                Diagnostics = plan.Diagnostics.Select(DiagnosticJson),
            }));
        }
        else
        {
            await stdout.WriteLineAsync($"Project: {plan.Project.Name} ({plan.Project.RootDirectory})");
            await stdout.WriteLineAsync($"Profile: {plan.Profile}");
            await WriteWavesAsync(stdout, plan.Waves);
            await stdout.WriteLineAsync("Packages:");
            int index = 0;
            foreach (PackagePlanEntry entry in plan.Entries)
            {
                string task = entry.Task is { Length: > 0 } value ? $"/{value}" : string.Empty;
                await stdout.WriteLineAsync(
                    $"  [{index++}] {entry.Name} ({entry.Path}) tool={entry.Tool}{task}");
                await stdout.WriteLineAsync(
                    entry.Cache.Status switch
                    {
                        PackagePlanCacheStatus.Hit => $"      cache: hit key={entry.Cache.Key}",
                        PackagePlanCacheStatus.Miss => $"      cache: miss key={entry.Cache.Key}",
                        PackagePlanCacheStatus.Disabled => "      cache: disabled",
                        _ => $"      cache: deferred ({entry.Cache.Reason})",
                    });
            }
            await WriteDiagnosticsAsync(stdout, plan.Diagnostics);
            await stdout.WriteLineAsync(plan.Succeeded ? "Plan OK" : "Plan failed");
        }
        return plan.Succeeded ? ExitSuccess : ExitFailure;
    }

    private static async Task<int> RunBuildAsync(
        CommandLineOptions commandLine,
        TextWriter stdout,
        CancellationToken cancellationToken,
        string planId)
    {
        string projectRoot = ResolveProjectRoot(commandLine.Project);
        object eventLock = new();
        Stopwatch? stopwatch = null;
        if (commandLine.Events)
        {
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Started(planId, "build", $"build {projectRoot}"));
            stopwatch = Stopwatch.StartNew();
        }
        PackageBuildReport report = commandLine.Events
            ? await PackageBuildService.BuildAsync(
                projectRoot,
                commandLine.BuildOptions,
                progress =>
                {
                    string status = progress.Status?.ToString().ToLowerInvariant() ?? "unknown";
                    string cache = progress.CacheHit ? " cache" : string.Empty;
                    WriteProtocolEvent(
                        stdout,
                        eventLock,
                        SubprocessEvent.Progress(
                            progress.Completed,
                            progress.Total,
                            $"{progress.Package} {status}{cache}",
                            planId,
                            "build"));
                },
                cancellationToken)
            : await PackageBuildService.BuildAsync(
                projectRoot,
                commandLine.BuildOptions,
                cancellationToken);
        int succeeded = report.Results.Count(result => result.Status == PackageBuildStatus.Succeeded);
        int failed = report.Results.Count(result => result.Status == PackageBuildStatus.Failed);
        int skipped = report.Results.Count(result => result.Status == PackageBuildStatus.Skipped);
        int cacheHits = report.Results.Count(result => result.CacheHit);
        if (commandLine.Events)
        {
            foreach (BuilderDiagnostic diagnostic in report.Diagnostics)
            {
                WriteProtocolEvent(
                    stdout,
                    eventLock,
                    SubprocessEvent.FromDiagnostic(diagnostic, planId, "build"));
            }
            foreach (PackageBuildResult result in report.Results)
            {
                foreach (PackageArtifact artifact in result.Artifacts)
                {
                    WriteProtocolEvent(
                        stdout,
                        eventLock,
                        SubprocessEvent.FromArtifact(
                            new SubprocessArtifact(
                                ArtifactUri(result.Manifest.Name, artifact.RelativePath),
                                artifact.RelativePath,
                                artifact.Size,
                                artifact.Sha256),
                            planId,
                            "build"));
                }
            }
            int exitCode = report.Succeeded ? ExitSuccess : ExitFailure;
            WriteProtocolEvent(
                stdout,
                eventLock,
                SubprocessEvent.Completed(
                    report.Succeeded,
                    exitCode,
                    stopwatch?.ElapsedMilliseconds,
                    planId,
                    "build",
                    $"{succeeded} succeeded, {failed} failed, {skipped} skipped, {cacheHits} cache hits"));
            return exitCode;
        }
        if (commandLine.Json)
        {
            await stdout.WriteLineAsync(Serialize(new
            {
                Command = "build",
                Succeeded = report.Succeeded,
                report.Profile,
                Summary = new
                {
                    Total = report.Results.Count,
                    Succeeded = succeeded,
                    Failed = failed,
                    Skipped = skipped,
                    CacheHits = cacheHits,
                },
                Waves = report.Waves,
                Packages = report.Results.Select(result => new
                {
                    Name = result.Manifest.Name,
                    Status = result.Status,
                    CacheHit = result.CacheHit,
                    result.CacheKey,
                    DurationMs = result.DurationMilliseconds,
                    result.ErrorCode,
                    result.ErrorMessage,
                    Artifacts = result.Artifacts.Select(artifact => new
                    {
                        Path = artifact.RelativePath,
                        artifact.Size,
                        artifact.Sha256,
                    }),
                    Diagnostics = result.Diagnostics.Select(DiagnosticJson),
                }),
                Diagnostics = report.Diagnostics.Select(DiagnosticJson),
            }));
        }
        else
        {
            await stdout.WriteLineAsync(
                $"Build {(report.Succeeded ? "succeeded" : "failed")}: {succeeded} succeeded, {failed} failed, {skipped} skipped, {cacheHits} cache hits");
            await WriteWavesAsync(stdout, report.Waves);
            foreach (PackageBuildResult result in report.Results)
            {
                string state = result.Status switch
                {
                    PackageBuildStatus.Succeeded when result.CacheHit => "cache-hit",
                    PackageBuildStatus.Succeeded => "ok",
                    PackageBuildStatus.Skipped => "skipped",
                    _ => "failed",
                };
                await stdout.WriteLineAsync(
                    $"  [{state}] {result.Manifest.Name} ({result.DurationMilliseconds} ms)");
                foreach (PackageArtifact artifact in result.Artifacts)
                {
                    await stdout.WriteLineAsync($"      artifact: {artifact.RelativePath} ({artifact.Size} bytes)");
                }
            }
            await WriteDiagnosticsAsync(stdout, report.Diagnostics);
        }
        return report.Succeeded ? ExitSuccess : ExitFailure;
    }

    private static async Task WriteWavesAsync(
        TextWriter writer,
        IReadOnlyList<IReadOnlyList<string>> waves)
    {
        await writer.WriteLineAsync($"Waves: {waves.Count}");
        for (int index = 0; index < waves.Count; index++)
        {
            await writer.WriteLineAsync($"  {index}: {string.Join(", ", waves[index])}");
        }
    }

    private static async Task WriteDiagnosticsAsync(
        TextWriter writer,
        IReadOnlyList<BuilderDiagnostic> diagnostics)
    {
        foreach (BuilderDiagnostic diagnostic in diagnostics)
        {
            string severity = diagnostic.Severity.ToString().ToLowerInvariant();
            string pass = string.IsNullOrEmpty(diagnostic.PassId) ? string.Empty : $" ({diagnostic.PassId})";
            await writer.WriteLineAsync($"{severity}[{diagnostic.Code}]{pass}: {diagnostic.Message}");
        }
    }

    private static object ProjectJson(ProjectManifest project, string profile) => new
    {
        project.Name,
        project.Version,
        project.RootDirectory,
        project.ManifestPath,
        Profile = profile,
    };

    private static object PackageCheckJson(PackageManifest package) => new
    {
        package.Name,
        package.Path,
        package.ManifestPath,
        package.Description,
        package.Dependencies,
        Tool = package.Build?.Tool,
        Task = package.Build?.Task,
        Module = package.Module is { } module
            ? new { module.Id, module.Version }
            : null,
        Cache = new
        {
            package.Cache.Enabled,
            package.Cache.Strategy,
        },
    };

    private static object DiagnosticJson(BuilderDiagnostic diagnostic) => new
    {
        diagnostic.Code,
        Severity = diagnostic.Severity.ToString().ToLowerInvariant(),
        diagnostic.Message,
        Pass = diagnostic.PassId,
    };

    private static string Serialize(object value) => JsonSerializer.Serialize(value, JsonOptions);

    private static void WriteProtocolEvent(
        TextWriter stdout,
        object syncRoot,
        SubprocessEvent subprocessEvent)
    {
        string line = SubprocessProtocol.Serialize(subprocessEvent);
        lock (syncRoot)
        {
            stdout.WriteLine(line);
        }
    }

    private static void WriteProtocolFailure(
        TextWriter stdout,
        object syncRoot,
        string planId,
        string taskId,
        string code,
        string message,
        int exitCode)
    {
        WriteProtocolEvent(
            stdout,
            syncRoot,
            SubprocessEvent.FromDiagnostic(
                new BuilderDiagnostic(code, DiagnosticSeverity.Error, message),
                planId,
                taskId));
        WriteProtocolEvent(
            stdout,
            syncRoot,
            SubprocessEvent.Completed(
                false,
                exitCode,
                planId: planId,
                taskId: taskId,
                message: message));
    }

    private static string ArtifactUri(string package, string relativePath)
    {
        IEnumerable<string> segments = new[] { package }.Concat(
            relativePath.Replace('\\', '/').Split('/', StringSplitOptions.RemoveEmptyEntries));
        return "artifact://" + string.Join("/", segments.Select(Uri.EscapeDataString));
    }

    private static JsonSerializerOptions CreateJsonOptions()
    {
        JsonSerializerOptions options = new()
        {
            PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
            WriteIndented = true,
        };
        options.Converters.Add(new JsonStringEnumConverter(JsonNamingPolicy.SnakeCaseLower));
        return options;
    }

    private static int ParsePositiveInt(string value, string option)
    {
        if (!int.TryParse(
            value,
            System.Globalization.NumberStyles.None,
            System.Globalization.CultureInfo.InvariantCulture,
            out int parsed)
            || parsed <= 0)
        {
            throw new CliUsageException($"option '{option}' requires a positive integer, got '{value}'");
        }
        return parsed;
    }

    private static string ResolveProjectRoot(string project)
    {
        string full = Path.GetFullPath(project);
        if (File.Exists(full))
        {
            if (!string.Equals(Path.GetFileName(full), ManifestFileNames.Project, StringComparison.OrdinalIgnoreCase))
            {
                throw new CliUsageException(
                    $"--project file '{project}' must point to {ManifestFileNames.Project}");
            }
            return Path.GetDirectoryName(full)
                ?? throw new BuilderException("cli.project-invalid", $"cannot resolve directory of '{project}'");
        }
        return full;
    }

    internal sealed class CliUsageException : Exception
    {
        public CliUsageException(string message)
            : base(message)
        {
        }
    }
}
