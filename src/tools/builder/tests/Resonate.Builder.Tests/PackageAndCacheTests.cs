using Xunit;

namespace Resonate.Builder.Tests;

public class PackageAndCacheTests
{
    [Fact]
    public void PackageGraphComputesCanonicalWaves()
    {
        PackageGraph graph = PackageGraph.Create([
            new PackageManifest("d", "packages/d", ["c"]),
            new PackageManifest("c", "packages/c", ["a", "b"]),
            new PackageManifest("b", "packages/b", []),
            new PackageManifest("a", "packages/a", []),
        ]);
        PackagePlan plan = graph.CreatePlan();
        Assert.Equal(3, plan.Waves.Count);
        Assert.Equal(["a", "b"], plan.Waves[0]);
        Assert.Equal(["c"], plan.Waves[1]);
        Assert.Equal(["d"], plan.Waves[2]);
        Assert.Equal(["a", "b", "c", "d"], plan.OrderedNames);
    }

    [Fact]
    public void PackageGraphRejectsInvalidManifests()
    {
        Assert.Equal(
            "package.duplicate-name",
            Assert.Throws<BuilderException>(() => PackageGraph.Create([
                new PackageManifest("a", "a", []),
                new PackageManifest("a", "b", []),
            ])).Code);
        Assert.Equal(
            "package.invalid-path",
            Assert.Throws<BuilderException>(() => PackageGraph.Create([
                new PackageManifest("a", "../outside", []),
            ])).Code);
        Assert.Equal(
            "package.unknown-dependency",
            Assert.Throws<BuilderException>(() => PackageGraph.Create([
                new PackageManifest("a", "a", ["missing"]),
            ]).CreatePlan()).Code);
        Assert.Equal(
            "package.cycle",
            Assert.Throws<BuilderException>(() => PackageGraph.Create([
                new PackageManifest("a", "a", ["b"]),
                new PackageManifest("b", "b", ["a"]),
            ]).CreatePlan()).Code);
    }

    [Fact]
    public void FileCacheStoreUsesHashedShardedPathsAndAtomicWrites()
    {
        string root = Path.Combine(Path.GetTempPath(), $"resonate-builder-cache-{Guid.NewGuid():N}");
        try
        {
            FileCacheStore cache = new(root);
            string key = FileCacheStore.ComputeKey("compile", "main.rs");
            Assert.Equal(key, FileCacheStore.ComputeKey("compile", "main.rs"));
            Assert.NotEqual(key, FileCacheStore.ComputeKey("compile", "other.rs"));
            string path = cache.PathFor("../escape");
            Assert.StartsWith(cache.Root, path, StringComparison.Ordinal);
            Assert.True(Path.GetFileName(path).Length == 64);

            Assert.False(cache.TryRead(key, out byte[] content));
            Assert.Empty(content);
            cache.Write(key, [1, 2, 3]);
            Assert.True(cache.TryRead(key, out content));
            Assert.Equal(new byte[] { 1, 2, 3 }, content);
            cache.Write(key, [4, 5]);
            Assert.True(cache.TryRead(key, out content));
            Assert.Equal(new byte[] { 4, 5 }, content);
            Assert.True(cache.Remove(key));
            Assert.False(cache.Remove(key));
            Assert.False(cache.TryRead(key, out _));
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
