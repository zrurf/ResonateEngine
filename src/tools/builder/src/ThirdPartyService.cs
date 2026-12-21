using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Resonate.Builder;

/// <summary>Options for materializing pinned third-party source checkouts.</summary>
public sealed record ThirdPartyFetchOptions(
    bool Force = false,
    TimeSpan? CommandTimeout = null);

/// <summary>One materialized third-party source checkout.</summary>
public sealed record ThirdPartyFetchResult(
    string Name,
    string Git,
    string? Tag,
    string? Commit,
    string ResolvedCommit,
    string Directory,
    bool Cached);

/// <summary>Result of fetching every third-party dependency declared by a project manifest.</summary>
public sealed record ThirdPartyFetchReport(
    string ProjectRoot,
    IReadOnlyList<ThirdPartyFetchResult> Dependencies);

/// <summary>
/// Fetches third-party source trees pinned in <c>resonate.toml</c> into the
/// ignored generated root. Checkouts live at
/// <c>.build/third_party/&lt;name&gt;/&lt;tag-or-commit&gt;</c> so native build
/// scripts can locate them without relying on a system package manager.
/// </summary>
public static class ThirdPartyService
{
    private const int MarkerSchema = 1;
    private const string MarkerFileName = ".resonate-third-party.json";
    private const string IndexFileName = "index.json";

    private static readonly JsonSerializerOptions MarkerJsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        WriteIndented = true,
    };

    public static async Task<ThirdPartyFetchReport> FetchAsync(
        string projectRoot,
        ThirdPartyFetchOptions? options = null,
        CancellationToken cancellationToken = default)
    {
        options ??= new();
        string root = Path.GetFullPath(projectRoot);
        string manifestPath = Path.Combine(root, ManifestFileNames.Project);
        if (!File.Exists(manifestPath))
        {
            throw ManifestErrors.Invalid(
                manifestPath,
                "manifest.not-found",
                $"project manifest '{ManifestFileNames.Project}' was not found");
        }
        ProjectManifest project = ManifestLoader.LoadProject(manifestPath);
        List<ThirdPartyFetchResult> results = [];
        foreach (ThirdPartyDependency dependency in project.ThirdParty ?? [])
        {
            cancellationToken.ThrowIfCancellationRequested();
            results.Add(await FetchOneAsync(project.RootDirectory, dependency, options, cancellationToken));
        }
        WriteIndex(project.RootDirectory, results);
        return new ThirdPartyFetchReport(project.RootDirectory, results);
    }

    /// <summary>Directory of a pinned source checkout relative to the generated root.</summary>
    public static string RelativeSourceDirectory(ThirdPartyDependency dependency)
    {
        string selector = dependency.Tag ?? dependency.Commit
            ?? throw new BuilderException(
                "third_party.invalid-dependency",
                $"third-party '{dependency.Name}' must declare 'tag' or 'commit'");
        return $"{dependency.Name}/{selector}";
    }

    private static async Task<ThirdPartyFetchResult> FetchOneAsync(
        string projectRoot,
        ThirdPartyDependency dependency,
        ThirdPartyFetchOptions options,
        CancellationToken cancellationToken)
    {
        string thirdPartyRoot = Path.Combine(projectRoot, ".build", "third_party");
        string destination = Path.Combine(
            thirdPartyRoot,
            dependency.Name,
            dependency.Tag ?? dependency.Commit!);
        if (!options.Force && TryReadMarker(destination, dependency, out string cachedCommit))
        {
            return new ThirdPartyFetchResult(
                dependency.Name,
                dependency.Git,
                dependency.Tag,
                dependency.Commit,
                cachedCommit,
                destination,
                Cached: true);
        }
        string parent = Path.GetDirectoryName(destination)
            ?? throw new BuilderException(
                "third_party.invalid-path",
                $"cannot resolve parent directory for third-party '{dependency.Name}'");
        Directory.CreateDirectory(parent);
        string temporary = Path.Combine(parent, $".tmp-{dependency.Name}-{Guid.NewGuid():N}");
        try
        {
            if (dependency.Tag is not null)
            {
                await RunGitAsync(
                    projectRoot,
                    [
                        "clone",
                        "--quiet",
                        "--depth",
                        "1",
                        "--branch",
                        dependency.Tag,
                        "--single-branch",
                        dependency.Git,
                        temporary,
                    ],
                    options.CommandTimeout,
                    cancellationToken);
            }
            else
            {
                Directory.CreateDirectory(temporary);
                await RunGitAsync(
                    temporary,
                    ["init", "--quiet"],
                    options.CommandTimeout,
                    cancellationToken);
                await RunGitAsync(
                    temporary,
                    ["remote", "add", "origin", dependency.Git],
                    options.CommandTimeout,
                    cancellationToken);
                await RunGitAsync(
                    temporary,
                    ["fetch", "--quiet", "--depth", "1", "origin", dependency.Commit!],
                    options.CommandTimeout,
                    cancellationToken);
                await RunGitAsync(
                    temporary,
                    ["-c", "advice.detachedHead=false", "checkout", "--quiet", "FETCH_HEAD"],
                    options.CommandTimeout,
                    cancellationToken);
            }
            ProcessResult head = await RunGitAsync(
                temporary,
                ["rev-parse", "HEAD"],
                options.CommandTimeout,
                cancellationToken);
            string resolvedCommit = head.StandardOutput.Trim().ToLowerInvariant();
            if (resolvedCommit.Length != 40 || !resolvedCommit.All(Uri.IsHexDigit))
            {
                throw new BuilderException(
                    "third_party.fetch-failed",
                    $"third-party '{dependency.Name}': git returned invalid commit '{resolvedCommit}'");
            }
            if (dependency.Commit is not null
                && !string.Equals(resolvedCommit, dependency.Commit, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "third_party.commit-mismatch",
                    $"third-party '{dependency.Name}': resolved commit {resolvedCommit} does not match pinned commit {dependency.Commit}");
            }
            SourceMarker marker = new(
                MarkerSchema,
                dependency.Name,
                dependency.Git,
                dependency.Tag,
                resolvedCommit);
            File.WriteAllText(
                Path.Combine(temporary, MarkerFileName),
                JsonSerializer.Serialize(marker, MarkerJsonOptions) + "\n",
                new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
            if (Directory.Exists(destination))
            {
                DeleteDirectory(destination);
            }
            Directory.Move(temporary, destination);
            return new ThirdPartyFetchResult(
                dependency.Name,
                dependency.Git,
                dependency.Tag,
                dependency.Commit,
                resolvedCommit,
                destination,
                Cached: false);
        }
        finally
        {
            if (Directory.Exists(temporary))
            {
                try
                {
                    DeleteDirectory(temporary);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                }
            }
        }
    }

    private static void DeleteDirectory(string directory)
    {
        foreach (string file in Directory.EnumerateFiles(directory, "*", SearchOption.AllDirectories))
        {
            File.SetAttributes(file, FileAttributes.Normal);
        }
        Directory.Delete(directory, recursive: true);
    }

    private static bool TryReadMarker(
        string directory,
        ThirdPartyDependency dependency,
        out string commit)
    {
        commit = string.Empty;
        string markerPath = Path.Combine(directory, MarkerFileName);
        if (!File.Exists(markerPath))
        {
            return false;
        }
        try
        {
            SourceMarker? marker = JsonSerializer.Deserialize<SourceMarker>(
                File.ReadAllText(markerPath),
                MarkerJsonOptions);
            if (marker is null
                || marker.Schema != MarkerSchema
                || !string.Equals(marker.Name, dependency.Name, StringComparison.Ordinal)
                || !string.Equals(marker.Git, dependency.Git, StringComparison.Ordinal)
                || !string.Equals(marker.Tag, dependency.Tag, StringComparison.Ordinal)
                || marker.Commit is null
                || marker.Commit.Length != 40
                || !marker.Commit.All(Uri.IsHexDigit))
            {
                return false;
            }
            if (dependency.Commit is not null
                && !string.Equals(marker.Commit, dependency.Commit, StringComparison.OrdinalIgnoreCase))
            {
                return false;
            }
            commit = marker.Commit.ToLowerInvariant();
            return true;
        }
        catch (JsonException)
        {
            return false;
        }
        catch (IOException)
        {
            return false;
        }
        catch (UnauthorizedAccessException)
        {
            return false;
        }
    }

    private static async Task<ProcessResult> RunGitAsync(
        string workingDirectory,
        IReadOnlyList<string> arguments,
        TimeSpan? timeout,
        CancellationToken cancellationToken)
    {
        ProcessResult result = await ProcessRunner.RunAsync(
            new ProcessRequest(
                "git",
                arguments,
                workingDirectory,
                Timeout: timeout),
            cancellationToken);
        if (!result.Succeeded)
        {
            string detail = (result.StandardError + "\n" + result.StandardOutput).Trim();
            if (detail.Length > 4000)
            {
                detail = detail[^4000..];
            }
            string reason = result.TimedOut
                ? "timed out"
                : result.Cancelled
                    ? "was cancelled"
                    : $"failed with exit code {result.ExitCode}";
            throw new BuilderException(
                "third_party.fetch-failed",
                $"third-party git command '{arguments[0]}' {reason}{(detail.Length == 0 ? string.Empty : $"\n{detail}")}");
        }
        return result;
    }

    private static void WriteIndex(
        string projectRoot,
        IReadOnlyList<ThirdPartyFetchResult> results)
    {
        string thirdPartyRoot = Path.Combine(projectRoot, ".build", "third_party");
        Directory.CreateDirectory(thirdPartyRoot);
        string index = JsonSerializer.Serialize(
            new
            {
                schema = MarkerSchema,
                dependencies = results
                    .OrderBy(result => result.Name, StringComparer.Ordinal)
                    .Select(result => new
                    {
                        name = result.Name,
                        git = result.Git,
                        tag = result.Tag,
                        commit = result.ResolvedCommit,
                        directory = Path.GetRelativePath(thirdPartyRoot, result.Directory)
                            .Replace('\\', '/'),
                    })
                    .ToList(),
            },
            MarkerJsonOptions);
        File.WriteAllText(
            Path.Combine(thirdPartyRoot, IndexFileName),
            index + "\n",
            new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
    }

    private sealed record SourceMarker(
        int Schema,
        string Name,
        string Git,
        string? Tag,
        string Commit);
}
