namespace Resonate.Builder;

/// <summary>Optional hooks for structured subprocess execution.</summary>
public sealed record SubprocessRunnerOptions
{
    /// <summary>When set, the reconstructed summary is published under <see cref="BlackboardPrefix"/>.</summary>
    public Blackboard? Blackboard { get; init; }

    public string BlackboardPrefix { get; init; } = "subprocess.";

    /// <summary>Called for each valid protocol event parsed from stdout.</summary>
    public Action<SubprocessEvent>? OnEvent { get; init; }
}

/// <summary>Result of running a subprocess that emits the JSON-lines protocol.</summary>
public sealed record SubprocessRunResult(
    ProcessResult Process,
    SubprocessRunSummary? Summary,
    IReadOnlyList<SubprocessEvent> Events,
    IReadOnlyList<BuilderDiagnostic> Diagnostics)
{
    public bool Succeeded =>
        Process.Succeeded
        && Summary is { Succeeded: true }
        && Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);

    public SubprocessRunSummary RequireSummary()
    {
        if (Summary is not null)
        {
            return Summary;
        }
        string detail = string.Join(
            "; ",
            Diagnostics
                .Where(diagnostic => diagnostic.Severity == DiagnosticSeverity.Error)
                .Select(diagnostic => diagnostic.Message));
        throw new BuilderException(
            "process.result-missing",
            string.IsNullOrEmpty(detail)
                ? "subprocess event stream did not include a result event"
                : $"subprocess event stream did not include a result event: {detail}");
    }
}

/// <summary>
/// Runs a subprocess while consuming structured JSON-line events from stdout,
/// combining protocol diagnostics with the final process exit state.
/// </summary>
public static class SubprocessProcessRunner
{
    public static async Task<SubprocessRunResult> RunAsync(
        ProcessRequest request,
        SubprocessRunnerOptions? options = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);
        SubprocessRunnerOptions runnerOptions = options ?? new SubprocessRunnerOptions();
        SubprocessEventAccumulator accumulator = new();
        Action<ProcessOutputLine>? callerCallback = request.OnOutputLine;
        ProcessRequest structuredRequest = request with
        {
            OnOutputLine = line =>
            {
                if (line.Stream == ProcessStream.StandardOutput)
                {
                    if (SubprocessProtocol.TryParseLine(
                            line.Text,
                            out SubprocessEvent? subprocessEvent,
                            out _))
                    {
                        accumulator.Consume(subprocessEvent!);
                        runnerOptions.OnEvent?.Invoke(subprocessEvent!);
                    }
                    else
                    {
                        accumulator.ConsumeLine(line.Text);
                    }
                }
                callerCallback?.Invoke(line);
            },
        };
        ProcessResult process = await ProcessRunner
            .RunAsync(structuredRequest, cancellationToken)
            .ConfigureAwait(false);
        List<BuilderDiagnostic> diagnostics = [.. accumulator.Diagnostics];
        bool built = accumulator.TryBuildSummary(out SubprocessRunSummary? summary, out _);
        if (built && summary is not null)
        {
            if (summary.ExitCode != process.ExitCode)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "process.protocol-invalid",
                    DiagnosticSeverity.Error,
                    $"result event exitCode {summary.ExitCode} does not match process exit code {process.ExitCode}"));
            }
            if (summary.Succeeded != process.Succeeded)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "process.protocol-invalid",
                    DiagnosticSeverity.Error,
                    $"result event succeeded={summary.Succeeded.ToString().ToLowerInvariant()} does not match process status"));
            }
            if (runnerOptions.Blackboard is not null)
            {
                accumulator.PublishToBlackboard(
                    runnerOptions.Blackboard,
                    runnerOptions.BlackboardPrefix);
            }
        }
        else
        {
            diagnostics.Add(new BuilderDiagnostic(
                "process.result-missing",
                DiagnosticSeverity.Error,
                "subprocess event stream did not include a result event"));
            summary = null;
        }
        return new SubprocessRunResult(
            process,
            summary,
            accumulator.Events,
            diagnostics);
    }
}

/// <summary>
/// Resolves structured subprocess artifact declarations to verified local
/// files under a base directory.
/// </summary>
public static class SubprocessArtifactResolver
{
    public static IReadOnlyList<PackageArtifact> ResolveFileArtifacts(
        IEnumerable<SubprocessArtifact> artifacts,
        string baseDirectory)
    {
        ArgumentNullException.ThrowIfNull(artifacts);
        if (string.IsNullOrWhiteSpace(baseDirectory))
        {
            throw new BuilderException(
                "process.artifact-invalid",
                "artifact base directory must not be empty");
        }
        string root = Path.GetFullPath(baseDirectory);
        List<PackageArtifact> resolved = [];
        HashSet<string> seen = new(StringComparer.OrdinalIgnoreCase);
        foreach (SubprocessArtifact artifact in artifacts)
        {
            ArgumentNullException.ThrowIfNull(artifact);
            if (string.IsNullOrWhiteSpace(artifact.RelativePath))
            {
                throw new BuilderException(
                    "process.artifact-invalid",
                    $"artifact '{artifact.Uri}' is missing a relativePath for file resolution");
            }
            string relative = ValidateRelativePath(artifact.RelativePath);
            if (!seen.Add(relative))
            {
                throw new BuilderException(
                    "process.artifact-invalid",
                    $"artifact relative path '{relative}' is declared more than once");
            }
            string fullPath = Path.GetFullPath(
                Path.Combine(root, relative.Replace('/', Path.DirectorySeparatorChar)));
            string prefix = root.EndsWith(Path.DirectorySeparatorChar)
                ? root
                : root + Path.DirectorySeparatorChar;
            StringComparison comparison = OperatingSystem.IsWindows()
                ? StringComparison.OrdinalIgnoreCase
                : StringComparison.Ordinal;
            if (!fullPath.StartsWith(prefix, comparison)
                && !string.Equals(fullPath, root, comparison))
            {
                throw new BuilderException(
                    "process.artifact-invalid",
                    $"artifact relative path '{relative}' escapes the artifact root");
            }
            if (!File.Exists(fullPath))
            {
                throw new BuilderException(
                    "process.artifact-missing",
                    $"artifact file '{relative}' does not exist under '{root}'");
            }
            PackageArtifact packageArtifact =
                PackageArtifactUtilities.DescribeFile(root, fullPath, relative);
            if (artifact.Size is { } declaredSize && declaredSize != packageArtifact.Size)
            {
                throw new BuilderException(
                    "process.artifact-mismatch",
                    $"artifact '{relative}' declared size {declaredSize} but file size is {packageArtifact.Size}");
            }
            if (artifact.Sha256 is { } declaredSha256
                && !string.Equals(declaredSha256, packageArtifact.Sha256, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "process.artifact-mismatch",
                    $"artifact '{relative}' declared sha256 {declaredSha256} but file sha256 is {packageArtifact.Sha256}");
            }
            resolved.Add(packageArtifact);
        }
        return resolved;
    }

    private static string ValidateRelativePath(string path)
    {
        string normalized = path.Replace('\\', '/');
        if (string.IsNullOrWhiteSpace(normalized)
            || Path.IsPathRooted(path)
            || normalized.StartsWith('/')
            || normalized.EndsWith('/'))
        {
            throw new BuilderException(
                "process.artifact-invalid",
                $"artifact relative path '{path}' must be a safe relative path");
        }
        foreach (string segment in normalized.Split('/'))
        {
            if (segment.Length == 0 || segment is "." or ".." || segment.Contains(':'))
            {
                throw new BuilderException(
                    "process.artifact-invalid",
                    $"artifact relative path '{path}' must be a safe relative path");
            }
        }
        return normalized;
    }
}
