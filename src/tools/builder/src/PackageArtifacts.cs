using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace Resonate.Builder;

/// <summary>One collected package output artifact.</summary>
public sealed record PackageArtifact(
    string RelativePath,
    string FullPath,
    long Size,
    string Sha256);

/// <summary>File hashing, collection, input tracking, and artifact caching helpers.</summary>
public static class PackageArtifactUtilities
{
    private static readonly HashSet<string> DefaultIgnoredInputDirectories = new(StringComparer.OrdinalIgnoreCase)
    {
        ".git",
        ".build",
        "bin",
        "obj",
        "target",
        "node_modules",
    };

    private static readonly string[] DefaultInputExcludes =
    [
        ".git/**",
        ".build/**",
        "bin/**",
        "obj/**",
        "target/**",
        "node_modules/**",
    ];

    public static string Sha256Hex(ReadOnlySpan<byte> data)
    {
        byte[] hash = SHA256.HashData(data);
        return Convert.ToHexString(hash).ToLowerInvariant();
    }

    public static string Sha256File(string path)
    {
        using FileStream stream = File.OpenRead(path);
        byte[] hash = SHA256.HashData(stream);
        return Convert.ToHexString(hash).ToLowerInvariant();
    }

    public static string NormalizeRelativePath(string path) => path.Replace('\\', '/');

    public static PackageArtifact DescribeFile(string baseDirectory, string fullPath, string relativePath)
    {
        FileInfo info = new(fullPath);
        return new PackageArtifact(
            NormalizeRelativePath(relativePath),
            Path.GetFullPath(fullPath),
            info.Length,
            Sha256File(fullPath));
    }

    public static IReadOnlyList<PackageArtifact> CollectFiles(
        string baseDirectory,
        IReadOnlyList<string> include,
        IReadOnlyList<string> exclude,
        bool defaultIgnoreDirectories = true)
    {
        if (include.Count == 0)
        {
            return [];
        }
        string root = Path.GetFullPath(baseDirectory);
        if (!Directory.Exists(root))
        {
            throw new BuilderException("artifacts.invalid-directory", $"artifact directory '{root}' does not exist");
        }
        List<GlobPattern> includePatterns = include.Select(GlobPattern.Compile).ToList();
        List<GlobPattern> excludePatterns = exclude.Select(GlobPattern.Compile).ToList();
        List<string> files = [];
        EnumerationOptions options = new()
        {
            RecurseSubdirectories = true,
            IgnoreInaccessible = true,
            AttributesToSkip = FileAttributes.ReparsePoint,
        };
        foreach (string file in Directory.EnumerateFiles(root, "*", options))
        {
            string relative = NormalizeRelativePath(Path.GetRelativePath(root, file));
            if (defaultIgnoreDirectories && IsUnderIgnoredDirectory(relative))
            {
                continue;
            }
            if (excludePatterns.Any(pattern => pattern.IsMatch(relative)))
            {
                continue;
            }
            if (!includePatterns.Any(pattern => pattern.IsMatch(relative)))
            {
                continue;
            }
            files.Add(relative);
        }
        files.Sort(StringComparer.Ordinal);
        List<PackageArtifact> artifacts = [];
        foreach (string relative in files)
        {
            string full = Path.Combine(root, relative.Replace('/', Path.DirectorySeparatorChar));
            artifacts.Add(DescribeFile(root, full, relative));
        }
        return artifacts;
    }

    private static bool IsUnderIgnoredDirectory(string relativePath)
    {
        foreach (string segment in relativePath.Split('/'))
        {
            if (DefaultIgnoredInputDirectories.Contains(segment))
            {
                return true;
            }
        }
        return false;
    }

    public static string ComputePackageInputHash(
        ProjectManifest project,
        PackageManifest package,
        PackageBuildOptions options)
    {
        ArgumentNullException.ThrowIfNull(project);
        ArgumentNullException.ThrowIfNull(package);
        ArgumentNullException.ThrowIfNull(options);
        string packageRoot = ResolvePackageRoot(project.RootDirectory, package.Path);
        StringBuilder builder = new();
        builder.Append("manifest\t").Append(Sha256File(package.ManifestPath)).Append('\n');
        IReadOnlyList<string> inputs = package.Cache.Inputs.Count > 0 ? package.Cache.Inputs : ["**"];
        List<string> excludes = [.. DefaultInputExcludes, .. package.Cache.Exclude];
        if (package.Artifacts is { Include.Count: > 0 } declaredArtifacts)
        {
            excludes.AddRange(declaredArtifacts.Include);
        }
        EnumerationOptions enumeration = new()
        {
            RecurseSubdirectories = true,
            IgnoreInaccessible = true,
            AttributesToSkip = FileAttributes.ReparsePoint,
        };
        List<GlobPattern> inputPatterns = inputs.Select(GlobPattern.Compile).ToList();
        List<GlobPattern> excludePatterns = excludes.Select(GlobPattern.Compile).ToList();
        List<string> files = [];
        foreach (string file in Directory.EnumerateFiles(packageRoot, "*", enumeration))
        {
            string relative = NormalizeRelativePath(Path.GetRelativePath(packageRoot, file));
            if (IsUnderIgnoredDirectory(relative))
            {
                continue;
            }
            if (excludePatterns.Any(pattern => pattern.IsMatch(relative)))
            {
                continue;
            }
            if (!inputPatterns.Any(pattern => pattern.IsMatch(relative)))
            {
                continue;
            }
            files.Add(relative);
        }
        files.Sort(StringComparer.Ordinal);
        foreach (string relative in files)
        {
            string full = Path.Combine(packageRoot, relative.Replace('/', Path.DirectorySeparatorChar));
            builder.Append("input\t")
                .Append(relative)
                .Append('\t')
                .Append(new FileInfo(full).Length)
                .Append('\t')
                .Append(Sha256File(full))
                .Append('\n');
        }
        return Sha256Hex(Encoding.UTF8.GetBytes(builder.ToString()));
    }

    public static string ResolvePackageRoot(string projectRoot, string packagePath)
    {
        string root = Path.GetFullPath(projectRoot);
        return packagePath == "."
            ? root
            : Path.GetFullPath(Path.Combine(root, packagePath.Replace('/', Path.DirectorySeparatorChar)));
    }
}

/// <summary>Content-addressed on-disk cache for package build artifacts.</summary>
public sealed class PackageArtifactCache
{
    private readonly string _root;

    public PackageArtifactCache(string root)
    {
        if (string.IsNullOrWhiteSpace(root))
        {
            throw new BuilderException("cache.invalid-root", "artifact cache root must not be empty");
        }
        _root = Path.GetFullPath(root);
    }

    public string Root => _root;

    public string EntryDirectory(string key)
    {
        if (string.IsNullOrEmpty(key) || key.Length < 2 || key.Any(ch => !Uri.IsHexDigit(ch)))
        {
            throw new BuilderException("cache.invalid-key", $"invalid artifact cache key '{key}'");
        }
        return Path.Combine(_root, key[..2], key);
    }

    /// <summary>
    /// Acquire an exclusive cross-process lock for an artifact cache entry.
    /// Lock files live under a dedicated <c>.locks</c> directory outside entry
    /// shards and are ignored by statistics and cleanup.
    /// </summary>
    public CacheLock AcquireLock(
        string key,
        TimeSpan? timeout = null,
        TimeSpan? retryDelay = null)
    {
        _ = EntryDirectory(key);
        return CacheLock.Acquire(LockPathFor(key), timeout, retryDelay);
    }

    private string LockPathFor(string key) => Path.Combine(_root, ".locks", key + ".lock");

    private void TryRemoveEmptyLockDirectory()
    {
        string lockDirectory = Path.Combine(_root, ".locks");
        try
        {
            if (Directory.Exists(lockDirectory)
                && !Directory.EnumerateFileSystemEntries(lockDirectory).Any())
            {
                Directory.Delete(lockDirectory);
            }
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
        }
    }

    private static void TryRemoveShard(string entryDirectory)
    {
        string? shard = Path.GetDirectoryName(entryDirectory);
        if (shard is null)
        {
            return;
        }
        try
        {
            if (Directory.Exists(shard) && !Directory.EnumerateFileSystemEntries(shard).Any())
            {
                Directory.Delete(shard);
            }
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
        }
    }

    public bool TryGet(string key, out IReadOnlyList<PackageArtifact> artifacts)
    {
        try
        {
            return TryGetCore(key, out artifacts);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or JsonException or ArgumentException)
        {
            artifacts = [];
            return false;
        }
    }

    private bool TryGetCore(string key, out IReadOnlyList<PackageArtifact> artifacts)
    {
        string entryDirectory = EntryDirectory(key);
        string manifestPath = Path.Combine(entryDirectory, "entry.json");
        if (!File.Exists(manifestPath))
        {
            artifacts = [];
            return false;
        }
        CacheManifest? manifest = JsonSerializer.Deserialize<CacheManifest>(File.ReadAllText(manifestPath));
        if (manifest is null || manifest.Artifacts is null)
        {
            artifacts = [];
            return false;
        }
        string filesDirectory = Path.Combine(entryDirectory, "files");
        List<PackageArtifact> stored = [];
        foreach (CacheArtifactEntry entry in manifest.Artifacts)
        {
            if (!IsSafeRelativePath(entry.RelativePath))
            {
                artifacts = [];
                return false;
            }
            string full = Path.GetFullPath(Path.Combine(
                filesDirectory,
                entry.RelativePath.Replace('/', Path.DirectorySeparatorChar)));
            string filesPrefix = filesDirectory + Path.DirectorySeparatorChar;
            if (!full.StartsWith(filesPrefix, StringComparison.OrdinalIgnoreCase) || !File.Exists(full))
            {
                artifacts = [];
                return false;
            }
            FileInfo info = new(full);
            if (info.Length != entry.Size || PackageArtifactUtilities.Sha256File(full) != entry.Sha256)
            {
                artifacts = [];
                return false;
            }
            stored.Add(new PackageArtifact(entry.RelativePath, full, entry.Size, entry.Sha256));
        }
        artifacts = stored;
        return true;
    }

    public IReadOnlyList<PackageArtifact> Store(string key, IReadOnlyList<PackageArtifact> artifacts)
    {
        ArgumentNullException.ThrowIfNull(artifacts);
        string entryDirectory = EntryDirectory(key);
        using CacheLock entryLock = AcquireLock(key);
        if (Directory.Exists(entryDirectory) && TryGet(key, out IReadOnlyList<PackageArtifact> existing))
        {
            return existing;
        }
        string parent = Path.GetDirectoryName(entryDirectory)
            ?? throw new BuilderException("cache.invalid-key", "cache entry path has no parent directory");
        Directory.CreateDirectory(parent);
        string tempDirectory = Path.Combine(parent, $"{Path.GetFileName(entryDirectory)}.{Guid.NewGuid():N}.tmp");
        string filesDirectory = Path.Combine(tempDirectory, "files");
        Directory.CreateDirectory(filesDirectory);
        try
        {
            List<CacheArtifactEntry> entries = [];
            foreach (PackageArtifact artifact in artifacts.OrderBy(artifact => artifact.RelativePath, StringComparer.Ordinal))
            {
                if (!IsSafeRelativePath(artifact.RelativePath))
                {
                    throw new BuilderException(
                        "artifacts.invalid-path",
                        $"artifact path '{artifact.RelativePath}' must be a safe relative path");
                }
                string target = Path.Combine(filesDirectory, artifact.RelativePath.Replace('/', Path.DirectorySeparatorChar));
                Directory.CreateDirectory(Path.GetDirectoryName(target)!);
                File.Copy(artifact.FullPath, target, overwrite: true);
                entries.Add(new CacheArtifactEntry(
                    artifact.RelativePath,
                    artifact.Size,
                    artifact.Sha256));
            }
            CacheManifest manifest = new() { Artifacts = entries };
            File.WriteAllText(
                Path.Combine(tempDirectory, "entry.json"),
                JsonSerializer.Serialize(manifest));
            if (Directory.Exists(entryDirectory))
            {
                if (TryGet(key, out IReadOnlyList<PackageArtifact> existingEntry))
                {
                    Directory.Delete(tempDirectory, recursive: true);
                    return existingEntry;
                }
                try
                {
                    Directory.Delete(entryDirectory, recursive: true);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    Directory.Delete(tempDirectory, recursive: true);
                    throw new BuilderException(
                        "cache.replace-failed",
                        $"failed to replace corrupt cache entry '{key}': {exception.Message}",
                        exception);
                }
            }
            try
            {
                Directory.Move(tempDirectory, entryDirectory);
            }
            catch (IOException exception)
            {
                if (Directory.Exists(tempDirectory))
                {
                    Directory.Delete(tempDirectory, recursive: true);
                }
                if (TryGet(key, out IReadOnlyList<PackageArtifact> raced))
                {
                    return raced;
                }
                throw new BuilderException(
                    "cache.write-failed",
                    $"failed to commit cache entry '{key}': {exception.Message}",
                    exception);
            }
            return TryGet(key, out IReadOnlyList<PackageArtifact> stored)
                ? stored
                : throw new BuilderException("cache.write-failed", $"failed to read back cache entry '{key}'");
        }
        catch
        {
            if (Directory.Exists(tempDirectory))
            {
                Directory.Delete(tempDirectory, recursive: true);
            }
            throw;
        }
    }

    public CacheStatistics GetStatistics()
    {
        List<ArtifactCacheEntryInfo> entries = EnumerateEntries();
        return new CacheStatistics(entries.Count, entries.Sum(entry => entry.Bytes));
    }

    public CachePruneResult Prune(long? maxBytes = null, TimeSpan? maxAge = null)
    {
        if (maxBytes is null && maxAge is null)
        {
            throw new BuilderException(
                "cache.invalid-prune",
                "artifact cache prune requires maxBytes or maxAge");
        }
        if (maxBytes is < 0)
        {
            throw new BuilderException("cache.invalid-prune", "maxBytes must not be negative");
        }
        if (maxAge is { } ageLimit && ageLimit < TimeSpan.Zero)
        {
            throw new BuilderException("cache.invalid-prune", "maxAge must not be negative");
        }
        List<ArtifactCacheEntryInfo> entries = EnumerateEntries();
        long remainingBytes = entries.Sum(entry => entry.Bytes);
        int remainingEntries = entries.Count;
        int removedEntries = 0;
        long removedBytes = 0;
        DateTime cutoff = maxAge is { } age
            ? DateTime.UtcNow - age
            : DateTime.MinValue;
        foreach (ArtifactCacheEntryInfo entry in entries
            .OrderBy(entry => entry.LastWriteUtc)
            .ThenBy(entry => entry.Directory, StringComparer.Ordinal))
        {
            bool expired = maxAge is not null && entry.LastWriteUtc < cutoff;
            bool overBudget = maxBytes is not null && remainingBytes > maxBytes.Value;
            if (!expired && !overBudget)
            {
                continue;
            }
            string entryKey = Path.GetFileName(entry.Directory);
            using (CacheLock? entryLock = CacheLock.TryAcquire(LockPathFor(entryKey)))
            {
                if (entryLock is null)
                {
                    continue;
                }
                try
                {
                    Directory.Delete(entry.Directory, recursive: true);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    continue;
                }
            }
            TryRemoveShard(entry.Directory);
            removedEntries++;
            removedBytes += entry.Bytes;
            remainingEntries--;
            remainingBytes -= entry.Bytes;
        }
        TryRemoveEmptyLockDirectory();
        return new CachePruneResult(
            removedEntries,
            removedBytes,
            remainingEntries,
            remainingBytes);
    }

    public CachePruneResult Clear()
    {
        List<ArtifactCacheEntryInfo> entries = EnumerateEntries();
        int removedEntries = 0;
        long removedBytes = 0;
        foreach (ArtifactCacheEntryInfo entry in entries
            .OrderBy(entry => entry.Directory, StringComparer.Ordinal))
        {
            string entryKey = Path.GetFileName(entry.Directory);
            using (CacheLock? entryLock = CacheLock.TryAcquire(LockPathFor(entryKey)))
            {
                if (entryLock is null)
                {
                    continue;
                }
                try
                {
                    Directory.Delete(entry.Directory, recursive: true);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    continue;
                }
            }
            TryRemoveShard(entry.Directory);
            removedEntries++;
            removedBytes += entry.Bytes;
        }
        TryRemoveEmptyLockDirectory();
        return new CachePruneResult(
            removedEntries,
            removedBytes,
            entries.Count - removedEntries,
            entries.Sum(entry => entry.Bytes) - removedBytes);
    }

    private List<ArtifactCacheEntryInfo> EnumerateEntries()
    {
        List<ArtifactCacheEntryInfo> entries = [];
        if (!Directory.Exists(_root))
        {
            return entries;
        }
        EnumerationOptions options = new()
        {
            RecurseSubdirectories = false,
            IgnoreInaccessible = true,
            AttributesToSkip = FileAttributes.ReparsePoint,
        };
        foreach (string shardDirectory in Directory.EnumerateDirectories(_root, "*", options))
        {
            if (string.Equals(
                Path.GetFileName(shardDirectory),
                ".locks",
                StringComparison.Ordinal))
            {
                continue;
            }
            foreach (string entryDirectory in Directory.EnumerateDirectories(shardDirectory, "*", options))
            {
            try
            {
                if (!File.Exists(Path.Combine(entryDirectory, "entry.json")))
                {
                    continue;
                }
                long bytes = 0;
                DateTime lastWriteUtc = File.GetLastWriteTimeUtc(Path.Combine(entryDirectory, "entry.json"));
                foreach (string file in Directory.EnumerateFiles(
                    entryDirectory,
                    "*",
                    new EnumerationOptions
                    {
                        RecurseSubdirectories = true,
                        IgnoreInaccessible = true,
                        AttributesToSkip = FileAttributes.ReparsePoint,
                    }))
                {
                    try
                    {
                        FileInfo info = new(file);
                        bytes += info.Length;
                        if (info.LastWriteTimeUtc > lastWriteUtc)
                        {
                            lastWriteUtc = info.LastWriteTimeUtc;
                        }
                    }
                    catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                    {
                    }
                }
                entries.Add(new ArtifactCacheEntryInfo(entryDirectory, bytes, lastWriteUtc));
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
            }
            }
        }
        return entries;
    }

    private sealed record ArtifactCacheEntryInfo(string Directory, long Bytes, DateTime LastWriteUtc);

    private static bool IsSafeRelativePath(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || Path.IsPathRooted(path))
        {
            return false;
        }
        string normalized = path.Replace('\\', '/');
        foreach (string segment in normalized.Split('/'))
        {
            if (segment.Length == 0 || segment == "." || segment == "..")
            {
                return false;
            }
        }
        return true;
    }

    private sealed class CacheManifest
    {
        public List<CacheArtifactEntry>? Artifacts { get; set; }
    }

    private sealed record CacheArtifactEntry(string RelativePath, long Size, string Sha256);
}
