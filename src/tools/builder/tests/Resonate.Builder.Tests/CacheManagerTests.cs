using Xunit;

namespace Resonate.Builder.Tests;

public class CacheManagerTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-cache-manager-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void DeleteDirectory(string root)
    {
        try
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public void CacheManagerIsolatesNamespacesAndAddressesEntriesByUri()
    {
        string root = CreateTempDirectory();
        try
        {
            CacheManager manager = new(root);
            Assert.Equal(Path.GetFullPath(root), manager.Root);
            FileCacheStore artifacts = manager.OpenNamespace("cache://package/artifacts");
            FileCacheStore artifactsAgain = manager.OpenNamespace("cache://package/artifacts");
            FileCacheStore shaders = manager.OpenNamespace("cache://shader/compiled");
            Assert.Same(artifacts, artifactsAgain);
            Assert.NotSame(artifacts, shaders);
            Assert.StartsWith(Path.GetFullPath(root), artifacts.Root, StringComparison.OrdinalIgnoreCase);
            Assert.StartsWith(Path.GetFullPath(root), shaders.Root, StringComparison.OrdinalIgnoreCase);
            Assert.NotEqual(artifacts.Root, shaders.Root);

            ResourceUri artifactEntry = ResourceUri.Parse("cache://package/artifacts/key-1");
            ResourceUri shaderEntry = CacheManager.EntryUri("shader/compiled", "key-1");
            Assert.Equal("cache://shader/compiled/key-1", shaderEntry.ToString());
            manager.Write(artifactEntry, [1, 2, 3]);
            manager.Write(shaderEntry, [9, 8]);

            Assert.True(manager.TryRead(artifactEntry, out byte[] artifactBytes));
            Assert.Equal(new byte[] { 1, 2, 3 }, artifactBytes);
            Assert.True(manager.TryRead(shaderEntry, out byte[] shaderBytes));
            Assert.Equal(new byte[] { 9, 8 }, shaderBytes);
            Assert.NotEqual(manager.PathFor(artifactEntry), manager.PathFor(shaderEntry));

            manager.Write(artifactEntry, [4, 5]);
            Assert.True(manager.TryRead(artifactEntry, out byte[] replaced));
            Assert.Equal(new byte[] { 4, 5 }, replaced);
            manager.Write(artifactEntry, ReadOnlySpan<byte>.Empty);
            Assert.True(manager.TryRead(artifactEntry, out byte[] empty));
            Assert.Empty(empty);

            Assert.True(manager.Remove(artifactEntry));
            Assert.False(manager.Remove(artifactEntry));
            Assert.False(manager.TryRead(artifactEntry, out _));
            Assert.True(manager.TryRead(shaderEntry, out byte[] stillThere));
            Assert.Equal(new byte[] { 9, 8 }, stillThere);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public void CacheManagerRejectsInvalidUrisAndUnsafeNamespaceSegments()
    {
        string root = CreateTempDirectory();
        try
        {
            CacheManager manager = new(root);
            Assert.Throws<BuilderException>(() => manager.OpenNamespace("task://package/artifacts"));
            Assert.Throws<BuilderException>(() => manager.OpenNamespace("cache://package/../evil"));
            Assert.Throws<BuilderException>(() => manager.OpenNamespace("cache://package/artifacts\evil"));
            Assert.Throws<BuilderException>(() => manager.OpenNamespace("cache://package/artifacts:stream"));
            ResourceUri namespaceOnly = ResourceUri.Parse("cache://package");
            Assert.NotNull(manager.OpenNamespace(namespaceOnly));
            Assert.Throws<BuilderException>(() => manager.Write(namespaceOnly, [1]));
            Assert.Throws<BuilderException>(() => manager.TryRead(namespaceOnly, out _));
            Assert.Throws<BuilderException>(() => CacheManager.EntryUri("package/artifacts", "bad key"));
            Assert.Throws<BuilderException>(() => CacheManager.EntryUri("package/artifacts", "bad/key"));
            Assert.Throws<BuilderException>(() => CacheManager.EntryUri("", "key"));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public void CacheManagerReportsStatisticsAndPrunesByAgeAndSize()
    {
        string root = CreateTempDirectory();
        try
        {
            CacheManager manager = new(root);
            ResourceUri a = ResourceUri.Parse("cache://package/artifacts/a");
            ResourceUri b = ResourceUri.Parse("cache://package/artifacts/b");
            ResourceUri c = ResourceUri.Parse("cache://shader/compiled/c");
            manager.Write(a, new byte[10]);
            manager.Write(b, new byte[20]);
            manager.Write(c, new byte[30]);
            DateTime now = DateTime.UtcNow;
            File.SetLastWriteTimeUtc(manager.PathFor(a), now - TimeSpan.FromDays(3));
            File.SetLastWriteTimeUtc(manager.PathFor(b), now - TimeSpan.FromDays(2));
            File.SetLastWriteTimeUtc(manager.PathFor(c), now - TimeSpan.FromHours(3));

            CacheStatistics statistics = manager.GetStatistics();
            Assert.Equal(3, statistics.EntryCount);
            Assert.Equal(60, statistics.TotalBytes);

            CachePruneResult byAge = manager.Prune(maxAge: TimeSpan.FromDays(1));
            Assert.Equal(2, byAge.RemovedEntries);
            Assert.Equal(30, byAge.RemovedBytes);
            Assert.Equal(1, byAge.RemainingEntries);
            Assert.Equal(30, byAge.RemainingBytes);
            Assert.False(manager.TryRead(a, out _));
            Assert.False(manager.TryRead(b, out _));
            Assert.True(manager.TryRead(c, out _));

            ResourceUri d = ResourceUri.Parse("cache://package/artifacts/d");
            ResourceUri e = ResourceUri.Parse("cache://package/artifacts/e");
            manager.Write(d, new byte[40]);
            manager.Write(e, new byte[50]);
            File.SetLastWriteTimeUtc(manager.PathFor(c), now - TimeSpan.FromHours(3));
            File.SetLastWriteTimeUtc(manager.PathFor(d), now - TimeSpan.FromHours(1));
            File.SetLastWriteTimeUtc(manager.PathFor(e), now - TimeSpan.FromMinutes(30));
            CachePruneResult bySize = manager.Prune(maxBytes: 60);
            Assert.Equal(2, bySize.RemovedEntries);
            Assert.Equal(70, bySize.RemovedBytes);
            Assert.Equal(1, bySize.RemainingEntries);
            Assert.Equal(50, bySize.RemainingBytes);
            Assert.True(manager.TryRead(e, out _));
            Assert.False(manager.TryRead(c, out _));
            Assert.False(manager.TryRead(d, out _));

            Assert.Throws<BuilderException>(() => manager.Prune());
            Assert.Throws<BuilderException>(() => manager.Prune(maxBytes: -1));
            Assert.Throws<BuilderException>(() => manager.Prune(maxAge: TimeSpan.FromSeconds(-1)));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public void CacheManagerScopesStatisticsPruneAndClearToOneNamespace()
    {
        string root = CreateTempDirectory();
        try
        {
            CacheManager manager = new(root);
            ResourceUri artifactsNs = ResourceUri.Parse("cache://package/artifacts");
            ResourceUri shadersNs = ResourceUri.Parse("cache://shader/compiled");
            ResourceUri packageArtifact = CacheManager.EntryUri("package/artifacts", "pkg");
            ResourceUri shaderArtifact = CacheManager.EntryUri("shader/compiled", "shd");
            manager.Write(packageArtifact, new byte[16]);
            manager.Write(shaderArtifact, new byte[24]);
            DateTime old = DateTime.UtcNow - TimeSpan.FromDays(5);
            File.SetLastWriteTimeUtc(manager.PathFor(packageArtifact), old);

            Assert.Equal(1, manager.GetNamespaceStatistics(artifactsNs).EntryCount);
            Assert.Equal(16, manager.GetNamespaceStatistics(artifactsNs).TotalBytes);
            Assert.Equal(24, manager.GetNamespaceStatistics(shadersNs).TotalBytes);
            Assert.Equal(40, manager.GetStatistics().TotalBytes);

            CachePruneResult pruned = manager.PruneNamespace(
                artifactsNs,
                maxAge: TimeSpan.FromDays(1));
            Assert.Equal(1, pruned.RemovedEntries);
            Assert.Equal(0, manager.GetNamespaceStatistics(artifactsNs).EntryCount);
            Assert.Equal(1, manager.GetNamespaceStatistics(shadersNs).EntryCount);

            manager.Write(packageArtifact, new byte[8]);
            CachePruneResult cleared = manager.ClearNamespace(shadersNs);
            Assert.Equal(1, cleared.RemovedEntries);
            Assert.Equal(24, cleared.RemovedBytes);
            Assert.Equal(0, cleared.RemainingEntries);
            Assert.True(manager.TryRead(packageArtifact, out _));
            Assert.False(manager.TryRead(shaderArtifact, out _));

            CachePruneResult clearedAll = manager.Clear();
            Assert.Equal(1, clearedAll.RemovedEntries);
            Assert.Equal(8, clearedAll.RemovedBytes);
            Assert.Equal(0, manager.GetStatistics().EntryCount);
            Assert.Throws<BuilderException>(() =>
                manager.GetNamespaceStatistics(ResourceUri.Parse("cache://package/../evil")));
            Assert.Throws<BuilderException>(() =>
                manager.ClearNamespace(ResourceUri.Parse("task://package/artifacts")));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
