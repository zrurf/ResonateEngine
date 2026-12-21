using System.Security.Cryptography;
using System.Text;

namespace Resonate.Builder;

/// <summary>Content-keyed file cache with sharded paths and atomic writes.</summary>
public sealed class FileCacheStore
{
    private readonly string _root;

    public FileCacheStore(string root)
    {
        if (string.IsNullOrWhiteSpace(root))
        {
            throw new BuilderException("cache.invalid-root", "cache root must not be empty");
        }
        _root = Path.GetFullPath(root);
        Directory.CreateDirectory(_root);
    }

    public string Root => _root;

    /// <summary>Compute a stable key from input parts.</summary>
    public static string ComputeKey(params string[] parts)
    {
        ArgumentNullException.ThrowIfNull(parts);
        string joined = string.Join('\0', parts);
        return HashHex(joined);
    }

    public string PathFor(string key)
    {
        if (string.IsNullOrEmpty(key))
        {
            throw new BuilderException("cache.invalid-key", "cache key must not be empty");
        }
        string hash = HashHex(key);
        return Path.Combine(_root, hash[..2], hash);
    }

    public bool TryRead(string key, out byte[] content)
    {
        string path = PathFor(key);
        if (!File.Exists(path))
        {
            content = [];
            return false;
        }
        content = File.ReadAllBytes(path);
        return true;
    }

    public void Write(string key, ReadOnlySpan<byte> content)
    {
        string path = PathFor(key);
        string? directory = Path.GetDirectoryName(path);
        if (directory is not null)
        {
            Directory.CreateDirectory(directory);
        }
        string temp = $"{path}.{Guid.NewGuid():N}.tmp";
        try
        {
            File.WriteAllBytes(temp, content.ToArray());
            File.Move(temp, path, overwrite: true);
        }
        catch
        {
            if (File.Exists(temp))
            {
                File.Delete(temp);
            }
            throw;
        }
    }

    public bool Remove(string key)
    {
        string path = PathFor(key);
        if (!File.Exists(path))
        {
            return false;
        }
        File.Delete(path);
        return true;
    }

    /// <summary>
    /// Acquire an exclusive cross-process lock associated with <paramref name="key"/>.
    /// Lock files live beside cache entries and are ignored by cache statistics.
    /// </summary>
    public CacheLock AcquireLock(
        string key,
        TimeSpan? timeout = null,
        TimeSpan? retryDelay = null)
    {
        string path = PathFor(key);
        return CacheLock.Acquire(path + ".lock", timeout, retryDelay);
    }

    private static string HashHex(string value)
    {
        byte[] hash = SHA256.HashData(Encoding.UTF8.GetBytes(value));
        return Convert.ToHexString(hash).ToLowerInvariant();
    }
}
