using System.Security.Cryptography;
using System.Text.Json;

namespace Resonate.Builder;

public sealed record AppBundleOptions
{
    public required string RuntimePackRoot { get; init; }
    public required string Rid { get; init; }
    public required string Tfm { get; init; }
    public required string ManagedAppDirectory { get; init; }
    public required string DestinationDirectory { get; init; }
    public required string EntryAssembly { get; init; }
    public string? RuntimeConfig { get; init; }
    public string? ContentDirectory { get; init; }
    public bool Overwrite { get; init; } = true;
}

public sealed record BundleFile(string Path, long Size, string Sha256);

public sealed record AppBundleManifest(
    int FormatVersion,
    string Rid,
    string Tfm,
    string EntryAssembly,
    string RuntimeConfig,
    IReadOnlyList<BundleFile> Files);

/// <summary>
/// Assembles a runnable app-local bundle from a staged runtime pack, a managed
/// application output directory, and optional content files, and records a
/// deterministic integrity manifest.
/// </summary>
public static class AppBundleStager
{
    public const string ManifestFileName = "resonate.bundle.json";
    public const int ManifestFormatVersion = 1;

    internal static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    public static AppBundleManifest Stage(AppBundleOptions options)
    {
        ArgumentNullException.ThrowIfNull(options);
        RequirePath(options.RuntimePackRoot, "bundle.invalid-runtime-pack", "runtime pack root");
        RequirePath(options.ManagedAppDirectory, "bundle.invalid-managed-dir", "managed app directory");
        RequirePath(options.DestinationDirectory, "bundle.invalid-destination", "destination directory");
        if (string.IsNullOrWhiteSpace(options.Rid))
        {
            throw new BuilderException("bundle.invalid-rid", "runtime identifier must not be empty");
        }
        if (string.IsNullOrWhiteSpace(options.Tfm))
        {
            throw new BuilderException("bundle.invalid-tfm", "target framework must not be empty");
        }
        if (string.IsNullOrWhiteSpace(options.EntryAssembly))
        {
            throw new BuilderException("bundle.invalid-entry", "entry assembly must not be empty");
        }
        ValidateSafeRelativePath(options.EntryAssembly, "bundle.invalid-entry", "entry assembly");

        string managedDirectory = Path.GetFullPath(options.ManagedAppDirectory);
        if (!Directory.Exists(managedDirectory))
        {
            throw new BuilderException(
                "bundle.managed-dir-missing",
                $"managed app directory '{options.ManagedAppDirectory}' does not exist");
        }
        if (!File.Exists(Path.Combine(managedDirectory, options.EntryAssembly)))
        {
            throw new BuilderException(
                "bundle.entry-missing",
                $"managed app directory is missing entry assembly '{options.EntryAssembly}'");
        }
        string runtimeConfig = string.IsNullOrWhiteSpace(options.RuntimeConfig)
            ? Path.ChangeExtension(options.EntryAssembly, ".runtimeconfig.json")
            : options.RuntimeConfig;
        if (!File.Exists(Path.Combine(managedDirectory, runtimeConfig)))
        {
            throw new BuilderException(
                "bundle.runtimeconfig-missing",
                $"managed app directory is missing runtime config '{runtimeConfig}'");
        }
        if (!string.IsNullOrWhiteSpace(options.ContentDirectory)
            && !Directory.Exists(options.ContentDirectory))
        {
            throw new BuilderException(
                "bundle.content-dir-missing",
                $"content directory '{options.ContentDirectory}' does not exist");
        }

        ValidateSafeRelativePath(options.RuntimeConfig ?? runtimeConfig, "bundle.invalid-entry", "runtime config");
        string runtimePackRoot = Path.GetFullPath(options.RuntimePackRoot);
        string? contentDirectory = string.IsNullOrWhiteSpace(options.ContentDirectory)
            ? null
            : Path.GetFullPath(options.ContentDirectory);
        string destination = Path.GetFullPath(options.DestinationDirectory);
        if (File.Exists(destination))
        {
            throw new BuilderException(
                "bundle.invalid-destination",
                $"destination path '{options.DestinationDirectory}' is a file, not a directory");
        }
        foreach ((string Label, string Source) in new (string, string)[]
        {
            ("runtime pack", runtimePackRoot),
            ("managed app", managedDirectory),
            ("content", contentDirectory ?? string.Empty),
        })
        {
            if (Source.Length > 0 && PathsOverlap(destination, Source))
            {
                throw new BuilderException(
                    "bundle.path-overlap",
                    $"destination directory '{options.DestinationDirectory}' overlaps the {Label} source directory '{Source}'");
            }
        }
        if (Directory.Exists(destination) && Directory.EnumerateFileSystemEntries(destination).Any())
        {
            if (!options.Overwrite)
            {
                throw new BuilderException(
                    "bundle.destination-not-empty",
                    $"destination directory '{options.DestinationDirectory}' is not empty");
            }
        }
        string parentDirectory = Path.GetDirectoryName(destination)
            ?? throw new BuilderException(
                "bundle.invalid-destination",
                $"destination directory '{options.DestinationDirectory}' has no parent directory");
        Directory.CreateDirectory(parentDirectory);
        string staging = Path.Combine(
            parentDirectory,
            $".{Path.GetFileName(destination)}.staging-{Guid.NewGuid():N}");
        try
        {
            RuntimePackStager.Stage(
                runtimePackRoot,
                options.Rid,
                options.Tfm,
                staging,
                overwrite: true);
            CopyDirectory(managedDirectory, staging, overwrite: true);
            if (contentDirectory is not null)
            {
                CopyDirectory(
                    contentDirectory,
                    Path.Combine(staging, "Content"),
                    overwrite: true);
            }
            RuntimePackStager.ValidateBundledRuntime(staging, options.Rid);
            if (!File.Exists(Path.Combine(staging, options.EntryAssembly)))
            {
                throw new BuilderException(
                    "bundle.entry-missing",
                    $"staged bundle is missing entry assembly '{options.EntryAssembly}'");
            }
            List<BundleFile> files = [];
            foreach (string file in Directory.EnumerateFiles(staging, "*", SearchOption.AllDirectories)
                .OrderBy(path => RelativePath(staging, path), StringComparer.Ordinal))
            {
                string relative = RelativePath(staging, file);
                if (relative == ManifestFileName)
                {
                    continue;
                }
                FileInfo info = new(file);
                files.Add(new BundleFile(relative, info.Length, HashFile(file)));
            }
            AppBundleManifest manifest = new(
                ManifestFormatVersion,
                options.Rid,
                options.Tfm,
                options.EntryAssembly,
                runtimeConfig,
                files);
            string manifestPath = Path.Combine(staging, ManifestFileName);
            string temporary = $"{manifestPath}.{Guid.NewGuid():N}.tmp";
            File.WriteAllText(temporary, JsonSerializer.Serialize(manifest, JsonOptions) + "\n");
            File.Move(temporary, manifestPath, overwrite: true);
            PublishStagedDirectory(staging, destination);
            staging = string.Empty;
            return manifest;
        }
        finally
        {
            if (staging.Length > 0 && Directory.Exists(staging))
            {
                TryDeleteDirectory(staging);
            }
        }
    }

    private static bool PathsOverlap(string left, string right)
    {
        string leftPath = Path.GetFullPath(left).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        string rightPath = Path.GetFullPath(right).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        if (string.Equals(leftPath, rightPath, StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        string leftPrefix = leftPath + Path.DirectorySeparatorChar;
        string rightPrefix = rightPath + Path.DirectorySeparatorChar;
        return leftPath.StartsWith(rightPrefix, StringComparison.OrdinalIgnoreCase)
            || rightPath.StartsWith(leftPrefix, StringComparison.OrdinalIgnoreCase);
    }

    private static void PublishStagedDirectory(string staging, string destination)
    {
        if (!Directory.Exists(destination))
        {
            Directory.Move(staging, destination);
            return;
        }
        string backup = destination.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar)
            + ".backup-"
            + Guid.NewGuid().ToString("N");
        Directory.Move(destination, backup);
        try
        {
            Directory.Move(staging, destination);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            if (!Directory.Exists(destination) && Directory.Exists(backup))
            {
                Directory.Move(backup, destination);
            }
            throw new BuilderException(
                "bundle.publish-failed",
                $"failed to publish staged bundle to '{destination}': {exception.Message}",
                exception);
        }
        TryDeleteDirectory(backup);
    }

    private static void TryDeleteDirectory(string path)
    {
        try
        {
            if (Directory.Exists(path))
            {
                Directory.Delete(path, recursive: true);
            }
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
        }
    }

    private static void ValidateSafeRelativePath(string value, string code, string label)
    {
        if (string.IsNullOrWhiteSpace(value) || Path.IsPathRooted(value))
        {
            throw new BuilderException(code, $"{label} must be a safe relative path");
        }
        string normalized = value.Replace('\\', '/');
        foreach (string segment in normalized.Split('/'))
        {
            if (segment.Length == 0 || segment == "." || segment == ".." || segment.Contains(':'))
            {
                throw new BuilderException(code, $"{label} must be a safe relative path");
            }
        }
    }

    private static void RequirePath(string value, string code, string label)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            throw new BuilderException(code, $"{label} must not be empty");
        }
    }

    private static void CopyDirectory(string sourceDirectory, string destinationDirectory, bool overwrite)
    {
        Directory.CreateDirectory(destinationDirectory);
        List<string> directories = Directory
            .EnumerateDirectories(sourceDirectory, "*", SearchOption.AllDirectories)
            .OrderBy(path => RelativePath(sourceDirectory, path), StringComparer.Ordinal)
            .ToList();
        foreach (string directory in directories)
        {
            Directory.CreateDirectory(Path.Combine(destinationDirectory, RelativePath(sourceDirectory, directory)));
        }
        foreach (string source in Directory.EnumerateFiles(sourceDirectory, "*", SearchOption.AllDirectories)
            .OrderBy(path => RelativePath(sourceDirectory, path), StringComparer.Ordinal))
        {
            string relative = RelativePath(sourceDirectory, source);
            File.Copy(source, Path.Combine(destinationDirectory, relative), overwrite);
        }
    }

    private static string RelativePath(string root, string path) =>
        Path.GetRelativePath(root, path).Replace('\\', '/');

    private static string HashFile(string path)
    {
        using FileStream stream = File.OpenRead(path);
        return Convert.ToHexString(SHA256.HashData(stream)).ToLowerInvariant();
    }
}
