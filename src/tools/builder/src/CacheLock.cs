using System.Diagnostics;

namespace Resonate.Builder;

/// <summary>
/// Cross-process exclusive lock file used to coordinate cache entry writes,
/// removals, and maintenance. Acquisition retries until the timeout elapses.
/// </summary>
public sealed class CacheLock : IDisposable
{
    private readonly string _path;
    private FileStream? _stream;

    private CacheLock(string path, FileStream stream)
    {
        _path = path;
        _stream = stream;
    }

    public string Path => _path;

    public bool IsHeld => _stream is not null;

    public static CacheLock Acquire(
        string lockPath,
        TimeSpan? timeout = null,
        TimeSpan? retryDelay = null)
    {
        if (string.IsNullOrWhiteSpace(lockPath))
        {
            throw new BuilderException("cache.invalid-lock", "cache lock path must not be empty");
        }
        TimeSpan effectiveTimeout = timeout ?? TimeSpan.FromSeconds(30);
        if (effectiveTimeout < TimeSpan.Zero)
        {
            throw new BuilderException("cache.invalid-lock", "cache lock timeout must not be negative");
        }
        TimeSpan effectiveDelay = retryDelay ?? TimeSpan.FromMilliseconds(25);
        if (effectiveDelay <= TimeSpan.Zero)
        {
            throw new BuilderException("cache.invalid-lock", "cache lock retry delay must be positive");
        }
        string fullPath = PrepareLockPath(lockPath);
        Stopwatch stopwatch = Stopwatch.StartNew();
        while (true)
        {
            if (TryOpenLock(fullPath, out CacheLock? acquired))
            {
                return acquired!;
            }
            TimeSpan remaining = effectiveTimeout - stopwatch.Elapsed;
            if (remaining <= TimeSpan.Zero)
            {
                throw new BuilderException(
                    "cache.lock-timeout",
                    $"timed out after {effectiveTimeout.TotalMilliseconds:0} ms acquiring cache lock '{fullPath}'");
            }
            TimeSpan sleep = remaining < effectiveDelay ? remaining : effectiveDelay;
            Thread.Sleep(sleep);
        }
    }

    /// <summary>
    /// Try to acquire a lock immediately without waiting. Returns <c>null</c>
    /// when another caller already holds the lock.
    /// </summary>
    public static CacheLock? TryAcquire(string lockPath)
    {
        if (string.IsNullOrWhiteSpace(lockPath))
        {
            throw new BuilderException("cache.invalid-lock", "cache lock path must not be empty");
        }
        string fullPath = PrepareLockPath(lockPath);
        return TryOpenLock(fullPath, out CacheLock? acquired) ? acquired : null;
    }

    private static string PrepareLockPath(string lockPath)
    {
        string fullPath = System.IO.Path.GetFullPath(lockPath);
        string? directory = System.IO.Path.GetDirectoryName(fullPath);
        if (directory is not null)
        {
            Directory.CreateDirectory(directory);
        }
        return fullPath;
    }

    private static bool TryOpenLock(string fullPath, out CacheLock? acquired)
    {
        try
        {
            FileStream stream = new(
                fullPath,
                FileMode.OpenOrCreate,
                FileAccess.ReadWrite,
                FileShare.None);
            acquired = new CacheLock(fullPath, stream);
            return true;
        }
        catch (IOException)
        {
            acquired = null;
            return false;
        }
    }

    public void Dispose()
    {
        FileStream? stream = Interlocked.Exchange(ref _stream, null);
        if (stream is null)
        {
            return;
        }
        stream.Dispose();
        // Keep the lock file in place. Deleting it after closing introduces a
        // Unix unlink race where another process can open the old inode just
        // before deletion and a third process then creates a new inode.
    }
}
