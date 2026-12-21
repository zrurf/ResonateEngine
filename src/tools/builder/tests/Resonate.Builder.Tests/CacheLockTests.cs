using System.Text;
using Xunit;

namespace Resonate.Builder.Tests;

public class CacheLockTests
{
    [Fact]
    public void CacheEntryLockTimesOutAndReleasesForReacquisition()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-cache-lock-{Guid.NewGuid():N}");
        try
        {
            CacheManager manager = new(root);
            ResourceUri entry = CacheManager.EntryUri("package/artifacts", "entry-1");
            using (CacheLock held = manager.AcquireLock(
                entry,
                TimeSpan.FromMilliseconds(100),
                TimeSpan.FromMilliseconds(5)))
            {
                Assert.True(held.IsHeld);
                BuilderException timeout = Assert.Throws<BuilderException>(() =>
                    manager.AcquireLock(
                        entry,
                        TimeSpan.FromMilliseconds(40),
                        TimeSpan.FromMilliseconds(5)));
                Assert.Equal("cache.lock-timeout", timeout.Code);

                manager.Write(entry, Encoding.UTF8.GetBytes("payload"));
                CacheStatistics stats = manager.GetStatistics();
                Assert.Equal(1, stats.EntryCount);
                Assert.Equal(7, stats.TotalBytes);
                Assert.True(manager.TryRead(entry, out byte[] content));
                Assert.Equal("payload", Encoding.UTF8.GetString(content));
            }
            using (CacheLock reacquired = manager.AcquireLock(
                entry,
                TimeSpan.FromMilliseconds(200),
                TimeSpan.FromMilliseconds(5)))
            {
                Assert.True(reacquired.IsHeld);
                Assert.Equal(1, manager.GetStatistics().EntryCount);
            }
            CachePruneResult cleared = manager.Clear();
            Assert.Equal(1, cleared.RemovedEntries);
            Assert.Equal(0, cleared.RemainingEntries);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void CacheLockValidatesArgumentsAndDisposeIsIdempotent()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-cache-lock-args-{Guid.NewGuid():N}");
        try
        {
            FileCacheStore store = new(root);
            Assert.Throws<BuilderException>(() => store.AcquireLock(""));
            Assert.Throws<BuilderException>(() => store.AcquireLock(
                "key",
                TimeSpan.FromMilliseconds(-1)));
            Assert.Throws<BuilderException>(() => store.AcquireLock(
                "key",
                TimeSpan.FromSeconds(1),
                TimeSpan.Zero));
            CacheLock cacheLock = store.AcquireLock("key");
            cacheLock.Dispose();
            cacheLock.Dispose();
            Assert.False(cacheLock.IsHeld);
            using CacheLock next = store.AcquireLock("key", TimeSpan.FromMilliseconds(100));
            Assert.True(next.IsHeld);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }


    [Fact]
    public void PackageArtifactCacheMaintenanceSkipsLockedEntriesAndCleansLockDirectory()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-package-lock-maint-{Guid.NewGuid():N}");
        try
        {
            PackageArtifactCache cache = new(root);
            string source = Path.Combine(root, "source");
            Directory.CreateDirectory(source);
            string one = Path.Combine(source, "one.txt");
            string two = Path.Combine(source, "two.txt");
            File.WriteAllText(one, "one");
            File.WriteAllText(two, "two");
            cache.Store("aabbcc", [PackageArtifactUtilities.DescribeFile(source, one, "one.txt")]);
            cache.Store("ddeeff", [PackageArtifactUtilities.DescribeFile(source, two, "two.txt")]);
            foreach (string key in new[] { "aabbcc", "ddeeff" })
            {
                foreach (string file in Directory.EnumerateFiles(
                    cache.EntryDirectory(key), "*", SearchOption.AllDirectories))
                {
                    File.SetLastWriteTimeUtc(file, DateTime.UtcNow - TimeSpan.FromDays(5));
                }
            }

            using (CacheLock held = cache.AcquireLock("aabbcc"))
            {
                Assert.Null(CacheLock.TryAcquire(Path.Combine(root, ".locks", "aabbcc.lock")));
                CachePruneResult pruned = cache.Prune(maxAge: TimeSpan.FromDays(1));
                Assert.Equal(1, pruned.RemovedEntries);
                Assert.Equal(1, pruned.RemainingEntries);
                Assert.True(cache.TryGet("aabbcc", out _));
                Assert.False(cache.TryGet("ddeeff", out _));

                cache.Store("ddeeff", [PackageArtifactUtilities.DescribeFile(source, two, "two.txt")]);
                CachePruneResult cleared = cache.Clear();
                Assert.Equal(1, cleared.RemovedEntries);
                Assert.Equal(1, cleared.RemainingEntries);
                Assert.True(cache.TryGet("aabbcc", out _));
                Assert.False(cache.TryGet("ddeeff", out _));
            }

            CachePruneResult finalClear = cache.Clear();
            Assert.Equal(1, finalClear.RemovedEntries);
            Assert.Equal(0, finalClear.RemainingEntries);
            Assert.Empty(Directory.Exists(Path.Combine(root, ".locks"))
                ? Directory.EnumerateFiles(Path.Combine(root, ".locks"))
                    .Where(path => !path.EndsWith(".lock", StringComparison.Ordinal))
                : []);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }


    [Fact]
    public void CacheManagerMaintenanceSkipsLockedNamespaceEntry()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-manager-lock-maint-{Guid.NewGuid():N}");
        try
        {
            CacheManager manager = new(root);
            ResourceUri locked = CacheManager.EntryUri("package/artifacts", "locked");
            ResourceUri free = CacheManager.EntryUri("package/artifacts", "free");
            manager.Write(locked, Encoding.UTF8.GetBytes("locked"));
            manager.Write(free, Encoding.UTF8.GetBytes("free"));
            File.SetLastWriteTimeUtc(manager.PathFor(locked), DateTime.UtcNow - TimeSpan.FromDays(5));
            File.SetLastWriteTimeUtc(manager.PathFor(free), DateTime.UtcNow - TimeSpan.FromDays(5));

            using (CacheLock held = manager.AcquireLock(locked))
            {
                CachePruneResult pruned = manager.Prune(maxAge: TimeSpan.FromDays(1));
                Assert.Equal(1, pruned.RemovedEntries);
                Assert.Equal(1, pruned.RemainingEntries);
                Assert.True(manager.TryRead(locked, out _));
                Assert.False(manager.TryRead(free, out _));

                manager.Write(free, Encoding.UTF8.GetBytes("free"));
                CachePruneResult cleared = manager.Clear();
                Assert.Equal(1, cleared.RemovedEntries);
                Assert.Equal(1, cleared.RemainingEntries);
                Assert.True(manager.TryRead(locked, out _));
                Assert.False(manager.TryRead(free, out _));
            }

            CachePruneResult finalClear = manager.Clear();
            Assert.Equal(1, finalClear.RemovedEntries);
            Assert.Equal(0, finalClear.RemainingEntries);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void PackageArtifactCacheEntryLockCoordinatesAndStaysOutOfStatistics()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-package-lock-{Guid.NewGuid():N}");
        try
        {
            PackageArtifactCache cache = new(root);
            string key = "abcdef0123456789";
            using (CacheLock held = cache.AcquireLock(
                key,
                TimeSpan.FromMilliseconds(100),
                TimeSpan.FromMilliseconds(5)))
            {
                BuilderException timeout = Assert.Throws<BuilderException>(() =>
                    cache.AcquireLock(
                        key,
                        TimeSpan.FromMilliseconds(40),
                        TimeSpan.FromMilliseconds(5)));
                Assert.Equal("cache.lock-timeout", timeout.Code);
                CacheStatistics stats = cache.GetStatistics();
                Assert.Equal(0, stats.EntryCount);
                Assert.Equal(0, stats.TotalBytes);
            }
            using (CacheLock reacquired = cache.AcquireLock(
                key,
                TimeSpan.FromMilliseconds(100),
                TimeSpan.FromMilliseconds(5)))
            {
                Assert.True(reacquired.IsHeld);
            }
            Assert.Throws<BuilderException>(() => cache.AcquireLock("bad-key!"));
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

}
