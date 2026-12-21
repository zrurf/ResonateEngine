namespace Resonate.Builder;

/// <summary>Aggregate file and byte counts for a cache root.</summary>
public sealed record CacheStatistics(long EntryCount, long TotalBytes);

/// <summary>Result of pruning cache entries by age or total size.</summary>
public sealed record CachePruneResult(
    int RemovedEntries,
    long RemovedBytes,
    long RemainingEntries,
    long RemainingBytes);

/// <summary>
/// URI-addressed cache manager. Cache URIs use the <c>cache://</c> scheme;
/// all path segments except the last select a cache namespace (for example
/// <c>cache://package/artifacts</c>), and the last segment is the entry key.
/// Each namespace is backed by an isolated <see cref="FileCacheStore"/>.
/// </summary>
public sealed class CacheManager
{
    private readonly string _root;
    private readonly object _gate = new();
    private readonly Dictionary<string, FileCacheStore> _namespaces = new(StringComparer.Ordinal);

    public CacheManager(string root)
    {
        if (string.IsNullOrWhiteSpace(root))
        {
            throw new BuilderException("cache.invalid-root", "cache root must not be empty");
        }
        _root = Path.GetFullPath(root);
    }

    public string Root => _root;

    public FileCacheStore OpenNamespace(string cacheUri)
    {
        return OpenNamespace(ResourceUri.Parse(cacheUri));
    }

    public FileCacheStore OpenNamespace(ResourceUri namespaceUri)
    {
        ArgumentNullException.ThrowIfNull(namespaceUri);
        ValidateScheme(namespaceUri);
        string[] segments = ValidateNamespaceSegments(namespaceUri.Path);
        string namespacePath = string.Join('/', segments);
        lock (_gate)
        {
            if (_namespaces.TryGetValue(namespacePath, out FileCacheStore? existing))
            {
                return existing;
            }
            string directory = Path.GetFullPath(
                Path.Combine(_root, Path.Combine(segments)));
            string rootPrefix = _root.EndsWith(Path.DirectorySeparatorChar)
                ? _root
                : _root + Path.DirectorySeparatorChar;
            if (!directory.StartsWith(rootPrefix, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "cache.invalid-uri",
                    $"cache namespace '{namespacePath}' escapes the cache root");
            }
            FileCacheStore store = new(directory);
            _namespaces.Add(namespacePath, store);
            return store;
        }
    }

    public bool TryRead(ResourceUri entryUri, out byte[] content)
    {
        (ResourceUri namespaceUri, string key) = SplitEntryUri(entryUri);
        return OpenNamespace(namespaceUri).TryRead(key, out content);
    }

    public void Write(ResourceUri entryUri, ReadOnlySpan<byte> content)
    {
        (ResourceUri namespaceUri, string key) = SplitEntryUri(entryUri);
        OpenNamespace(namespaceUri).Write(key, content);
    }

    public bool Remove(ResourceUri entryUri)
    {
        (ResourceUri namespaceUri, string key) = SplitEntryUri(entryUri);
        return OpenNamespace(namespaceUri).Remove(key);
    }

    public string PathFor(ResourceUri entryUri)
    {
        (ResourceUri namespaceUri, string key) = SplitEntryUri(entryUri);
        return OpenNamespace(namespaceUri).PathFor(key);
    }

    /// <summary>Acquire an exclusive lock for a URI cache entry.</summary>
    public CacheLock AcquireLock(
        ResourceUri entryUri,
        TimeSpan? timeout = null,
        TimeSpan? retryDelay = null)
    {
        (ResourceUri namespaceUri, string key) = SplitEntryUri(entryUri);
        return OpenNamespace(namespaceUri).AcquireLock(key, timeout, retryDelay);
    }

    /// <summary>Create a conventional cache entry URI from a namespace path and key.</summary>
    public static ResourceUri EntryUri(string namespacePath, string key)
    {
        if (string.IsNullOrWhiteSpace(namespacePath))
        {
            throw new BuilderException("cache.invalid-uri", "cache namespace path must not be empty");
        }
        if (string.IsNullOrEmpty(key)
            || key.Contains('/')
            || key.Any(char.IsWhiteSpace))
        {
            throw new BuilderException(
                "cache.invalid-key",
                $"cache key '{key}' must be a single non-whitespace URI path segment");
        }
        return ResourceUri.Parse($"cache://{namespacePath.Trim('/')}/{key}");
    }

    public CacheStatistics GetStatistics()
    {
        return GetScopeStatistics(_root);
    }

    /// <summary>Statistics limited to one URI cache namespace.</summary>
    public CacheStatistics GetNamespaceStatistics(ResourceUri namespaceUri)
    {
        return GetScopeStatistics(ResolveNamespaceDirectory(namespaceUri));
    }

    private CacheStatistics GetScopeStatistics(string scopeRoot)
    {
        lock (_gate)
        {
            List<(string Path, long Size, DateTime LastWriteUtc)> entries =
                EnumerateEntries(scopeRoot);
            return new CacheStatistics(entries.Count, entries.Sum(entry => entry.Size));
        }
    }

    /// <summary>
    /// Remove entries older than <paramref name="maxAge"/> and then oldest
    /// entries until the remaining total size is at most <paramref name="maxBytes"/>.
    /// At least one criterion must be supplied.
    /// </summary>
    public CachePruneResult Prune(long? maxBytes = null, TimeSpan? maxAge = null)
    {
        return PruneScope(_root, maxBytes, maxAge);
    }

    /// <summary>Prune entries within one URI cache namespace.</summary>
    public CachePruneResult PruneNamespace(
        ResourceUri namespaceUri,
        long? maxBytes = null,
        TimeSpan? maxAge = null)
    {
        return PruneScope(ResolveNamespaceDirectory(namespaceUri), maxBytes, maxAge);
    }

    private CachePruneResult PruneScope(string scopeRoot, long? maxBytes, TimeSpan? maxAge)
    {
        ValidatePruneCriteria(maxBytes, maxAge);
        lock (_gate)
        {
            List<(string Path, long Size, DateTime LastWriteUtc)> entries =
                EnumerateEntries(scopeRoot);
            long remainingBytes = entries.Sum(entry => entry.Size);
            int remainingEntries = entries.Count;
            int removedEntries = 0;
            long removedBytes = 0;
            DateTime cutoff = maxAge is { } age
                ? DateTime.UtcNow - age
                : DateTime.MinValue;
            foreach ((string path, long size, DateTime lastWriteUtc) in entries
                .OrderBy(entry => entry.LastWriteUtc)
                .ThenBy(entry => entry.Path, StringComparer.Ordinal))
            {
                bool expired = maxAge is not null && lastWriteUtc < cutoff;
                bool overBudget = maxBytes is not null && remainingBytes > maxBytes.Value;
                if (!expired && !overBudget)
                {
                    continue;
                }
                if (!TryDeleteEntryFile(path))
                {
                    continue;
                }
                removedEntries++;
                removedBytes += size;
                remainingEntries--;
                remainingBytes -= size;
            }
            return new CachePruneResult(
                removedEntries,
                removedBytes,
                remainingEntries,
                remainingBytes);
        }
    }

    private static bool TryDeleteEntryFile(string path)
    {
        using CacheLock? entryLock = CacheLock.TryAcquire(path + ".lock");
        if (entryLock is null)
        {
            return false;
        }
        try
        {
            File.Delete(path);
            return true;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    private static void ValidatePruneCriteria(long? maxBytes, TimeSpan? maxAge)
    {
        if (maxBytes is null && maxAge is null)
        {
            throw new BuilderException(
                "cache.invalid-prune",
                "cache prune requires maxBytes or maxAge");
        }
        if (maxBytes is < 0)
        {
            throw new BuilderException("cache.invalid-prune", "maxBytes must not be negative");
        }
        if (maxAge is { } ageLimit && ageLimit < TimeSpan.Zero)
        {
            throw new BuilderException("cache.invalid-prune", "maxAge must not be negative");
        }
    }

    /// <summary>Remove every cache entry under the cache root.</summary>
    public CachePruneResult Clear()
    {
        return ClearScope(_root);
    }

    /// <summary>Remove every entry within one URI cache namespace.</summary>
    public CachePruneResult ClearNamespace(ResourceUri namespaceUri)
    {
        return ClearScope(ResolveNamespaceDirectory(namespaceUri));
    }

    private CachePruneResult ClearScope(string scopeRoot)
    {
        lock (_gate)
        {
            List<(string Path, long Size, DateTime LastWriteUtc)> entries =
                EnumerateEntries(scopeRoot);
            int removedEntries = 0;
            long removedBytes = 0;
            foreach ((string path, long size, _) in entries)
            {
                if (!TryDeleteEntryFile(path))
                {
                    continue;
                }
                removedEntries++;
                removedBytes += size;
            }
            List<(string Path, long Size, DateTime LastWriteUtc)> remaining =
                EnumerateEntries(scopeRoot);
            return new CachePruneResult(
                removedEntries,
                removedBytes,
                remaining.Count,
                remaining.Sum(entry => entry.Size));
        }
    }

    private static List<(string Path, long Size, DateTime LastWriteUtc)> EnumerateEntries(
        string scopeRoot)
    {
        List<(string Path, long Size, DateTime LastWriteUtc)> entries = [];
        if (!Directory.Exists(scopeRoot))
        {
            return entries;
        }
        EnumerationOptions options = new()
        {
            RecurseSubdirectories = true,
            IgnoreInaccessible = true,
            AttributesToSkip = FileAttributes.ReparsePoint,
        };
        foreach (string file in Directory.EnumerateFiles(scopeRoot, "*", options))
        {
            if (!IsManagedEntryFile(scopeRoot, file))
            {
                continue;
            }
            try
            {
                FileInfo info = new(file);
                entries.Add((file, info.Length, info.LastWriteTimeUtc));
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
            }
        }
        return entries;
    }

    /// <summary>
    /// FileCacheStore entries end in &lt;2-hex-shard&gt;/&lt;64-hex-hash&gt;, with the
    /// hash starting with the shard name. Namespace directories may precede
    /// that suffix. Restricting maintenance to this shape keeps CacheManager
    /// operations from touching package artifact cache entries.
    /// </summary>
    private static bool IsManagedEntryFile(string scopeRoot, string file)
    {
        string relative = Path.GetRelativePath(scopeRoot, file);
        string[] segments = relative.Split(
            [Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar],
            StringSplitOptions.RemoveEmptyEntries);
        if (segments.Length < 2)
        {
            return false;
        }
        string shard = segments[^2];
        string name = segments[^1];
        return shard.Length == 2
            && IsHex(shard)
            && name.Length == 64
            && IsHex(name)
            && name.StartsWith(shard, StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsHex(string value)
    {
        foreach (char character in value)
        {
            if (!Uri.IsHexDigit(character))
            {
                return false;
            }
        }
        return true;
    }

    private string ResolveNamespaceDirectory(ResourceUri namespaceUri)
    {
        ArgumentNullException.ThrowIfNull(namespaceUri);
        ValidateScheme(namespaceUri);
        string[] segments = ValidateNamespaceSegments(namespaceUri.Path);
        string namespacePath = string.Join('/', segments);
        string directory = Path.GetFullPath(Path.Combine(_root, Path.Combine(segments)));
        string rootPrefix = _root.EndsWith(Path.DirectorySeparatorChar)
            ? _root
            : _root + Path.DirectorySeparatorChar;
        if (!directory.StartsWith(rootPrefix, StringComparison.OrdinalIgnoreCase))
        {
            throw new BuilderException(
                "cache.invalid-uri",
                $"cache namespace '{namespacePath}' escapes the cache root");
        }
        return directory;
    }

    private static void ValidateScheme(ResourceUri uri)
    {
        if (!string.Equals(uri.Scheme, "cache", StringComparison.Ordinal))
        {
            throw new BuilderException(
                "cache.invalid-uri",
                $"cache URI must use the 'cache' scheme, got '{uri}'");
        }
    }

    private static string[] ValidateNamespaceSegments(string path)
    {
        string[] segments = path.Split('/');
        foreach (string segment in segments)
        {
            if (segment.Length == 0
                || segment is "." or ".."
                || segment.Any(ch => !(char.IsAsciiLetterOrDigit(ch) || ch is '-' or '_' or '.')))
            {
                throw new BuilderException(
                    "cache.invalid-uri",
                    $"invalid cache namespace segment '{segment}'");
            }
        }
        return segments;
    }

    private static (ResourceUri NamespaceUri, string Key) SplitEntryUri(ResourceUri entryUri)
    {
        ArgumentNullException.ThrowIfNull(entryUri);
        ValidateScheme(entryUri);
        int split = entryUri.Path.LastIndexOf('/');
        if (split <= 0 || split == entryUri.Path.Length - 1)
        {
            throw new BuilderException(
                "cache.invalid-uri",
                $"cache entry URI '{entryUri}' must contain a namespace path and key");
        }
        string namespacePath = entryUri.Path[..split];
        string key = entryUri.Path[(split + 1)..];
        if (string.IsNullOrEmpty(key))
        {
            throw new BuilderException("cache.invalid-key", "cache key must not be empty");
        }
        ResourceUri namespaceUri = ResourceUri.Parse($"cache://{namespacePath}");
        ValidateNamespaceSegments(namespaceUri.Path);
        return (namespaceUri, key);
    }
}
