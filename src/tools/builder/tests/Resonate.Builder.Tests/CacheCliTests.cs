using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class CacheCliTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-cache-cli-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static async Task<(int Code, string Stdout, string Stderr)> RunAsync(params string[] args)
    {
        using StringWriter stdout = new();
        using StringWriter stderr = new();
        int code = await BuilderCli.RunAsync(args, stdout, stderr);
        return (code, stdout.ToString(), stderr.ToString());
    }

    private static PackageArtifact MakeArtifact(string root, string name, string content)
    {
        string path = Path.Combine(root, name);
        File.WriteAllText(path, content);
        return PackageArtifactUtilities.DescribeFile(root, path, "out.txt");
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
    public async Task CacheCliReportsStatsAndPrunesArtifactEntries()
    {
        string root = CreateTempDirectory();
        try
        {
            string cacheRoot = Path.Combine(root, "cache");
            PackageArtifactCache cache = new(cacheRoot);
            cache.Store("aabbcc", [MakeArtifact(root, "one.txt", "one!")]);
            cache.Store("ddeeff", [MakeArtifact(root, "two.txt", "two!!")]);
            CacheStatistics expected = cache.GetStatistics();
            Assert.Equal(2, expected.EntryCount);

            (int statsCode, string statsOut, string statsErr) = await RunAsync(
                "cache", "stats", "--cache-dir", cacheRoot, "--json");
            Assert.Equal(0, statsCode);
            Assert.Equal(string.Empty, statsErr);
            using (JsonDocument document = JsonDocument.Parse(statsOut))
            {
                Assert.Equal("cache.stats", document.RootElement.GetProperty("command").GetString());
                Assert.True(document.RootElement.GetProperty("succeeded").GetBoolean());
                JsonElement statistics = document.RootElement.GetProperty("statistics");
                Assert.Equal(2, statistics.GetProperty("entryCount").GetInt64());
                Assert.Equal(expected.TotalBytes, statistics.GetProperty("totalBytes").GetInt64());
            }

            (int humanCode, string humanOut, _) = await RunAsync(
                "cache", "stats", "--cache-dir", cacheRoot);
            Assert.Equal(0, humanCode);
            Assert.Contains("Entries: 2", humanOut);
            Assert.Contains("Cache root:", humanOut);

            (int eventsCode, string eventsOut, _) = await RunAsync(
                "cache", "stats", "--cache-dir", cacheRoot, "--events");
            Assert.Equal(0, eventsCode);
            string[] eventLines = eventsOut.Split('\n', StringSplitOptions.RemoveEmptyEntries);
            Assert.Equal(2, eventLines.Length);
            Assert.True(SubprocessProtocol.TryParseLine(eventLines[0], out SubprocessEvent? started, out _));
            Assert.Equal(SubprocessEventType.Started, started!.Type);
            Assert.Equal("cache.stats", started.TaskId);
            Assert.True(SubprocessProtocol.TryParseLine(eventLines[1], out SubprocessEvent? result, out _));
            Assert.Equal(SubprocessEventType.Result, result!.Type);
            Assert.True(result.Succeeded);

            string oldEntry = cache.EntryDirectory("aabbcc");
            DateTime oldTime = DateTime.UtcNow - TimeSpan.FromDays(3);
            foreach (string file in Directory.EnumerateFiles(oldEntry, "*", SearchOption.AllDirectories))
            {
                File.SetLastWriteTimeUtc(file, oldTime);
            }
            (int pruneCode, string pruneOut, string pruneErr) = await RunAsync(
                "cache", "prune", "--cache-dir", cacheRoot, "--max-age-days", "1", "--json");
            Assert.Equal(0, pruneCode);
            Assert.Equal(string.Empty, pruneErr);
            using (JsonDocument document = JsonDocument.Parse(pruneOut))
            {
                Assert.Equal("cache.prune", document.RootElement.GetProperty("command").GetString());
                JsonElement resultElement = document.RootElement.GetProperty("result");
                Assert.Equal(1, resultElement.GetProperty("removedEntries").GetInt32());
                Assert.Equal(1, resultElement.GetProperty("remainingEntries").GetInt32());
                Assert.True(resultElement.GetProperty("removedBytes").GetInt64() > 0);
            }
            Assert.False(cache.TryGet("aabbcc", out _));
            Assert.True(cache.TryGet("ddeeff", out _));

            (int usageCode, string usageOut, string usageErr) = await RunAsync(
                "cache", "prune", "--cache-dir", cacheRoot, "--json");
            Assert.Equal(2, usageCode);
            Assert.Equal(string.Empty, usageErr);
            Assert.Contains("cli.invalid-arguments", usageOut);
            (int badBytesCode, _, string badBytesErr) = await RunAsync(
                "cache", "prune", "--cache-dir", cacheRoot, "--max-bytes", "-1");
            Assert.Equal(2, badBytesCode);
            Assert.Contains("--max-bytes", badBytesErr);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
    [Fact]
    public async Task CacheCliClearRemovesAllArtifactEntries()
    {
        string root = CreateTempDirectory();
        try
        {
            string cacheRoot = Path.Combine(root, "cache");
            PackageArtifactCache cache = new(cacheRoot);
            cache.Store("aabbcc", [MakeArtifact(root, "one.txt", "one!")]);
            cache.Store("ddeeff", [MakeArtifact(root, "two.txt", "two!!")]);
            CacheStatistics before = cache.GetStatistics();
            (int code, string stdout, string stderr) = await RunAsync(
                "cache", "clear", "--cache-dir", cacheRoot, "--json");
            Assert.Equal(0, code);
            Assert.Equal(string.Empty, stderr);
            using (JsonDocument document = JsonDocument.Parse(stdout))
            {
                Assert.Equal("cache.clear", document.RootElement.GetProperty("command").GetString());
                JsonElement result = document.RootElement.GetProperty("result");
                Assert.Equal(2, result.GetProperty("removedEntries").GetInt32());
                Assert.Equal(before.TotalBytes, result.GetProperty("removedBytes").GetInt64());
                Assert.Equal(0, result.GetProperty("remainingEntries").GetInt32());
            }
            Assert.Equal(0, cache.GetStatistics().EntryCount);
            (int againCode, string againOut, _) = await RunAsync(
                "cache", "clear", "--cache-dir", cacheRoot);
            Assert.Equal(0, againCode);
            Assert.Contains("Removed: 0 entries", againOut);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CacheCliNamespaceOptionScopesStatsPruneAndClear()
    {
        string root = CreateTempDirectory();
        try
        {
            string cacheRoot = Path.Combine(root, "cache");
            CacheManager manager = new(cacheRoot);
            ResourceUri scoped = CacheManager.EntryUri("package/artifacts", "scoped");
            ResourceUri other = CacheManager.EntryUri("shader/compiled", "other");
            manager.Write(scoped, new byte[12]);
            manager.Write(other, new byte[34]);
            File.SetLastWriteTimeUtc(manager.PathFor(scoped), DateTime.UtcNow - TimeSpan.FromDays(4));

            (int statsCode, string statsOut, string statsErr) = await RunAsync(
                "cache", "stats", "--cache-dir", cacheRoot, "--namespace", "package/artifacts", "--json");
            Assert.Equal(0, statsCode);
            Assert.Equal(string.Empty, statsErr);
            using (JsonDocument document = JsonDocument.Parse(statsOut))
            {
                Assert.Equal("cache://package/artifacts", document.RootElement.GetProperty("namespace").GetString());
                JsonElement statistics = document.RootElement.GetProperty("statistics");
                Assert.Equal(1, statistics.GetProperty("entryCount").GetInt64());
                Assert.Equal(12, statistics.GetProperty("totalBytes").GetInt64());
            }

            (int pruneCode, string pruneOut, _) = await RunAsync(
                "cache", "prune", "--cache-dir", cacheRoot, "--namespace", "cache://package/artifacts",
                "--max-age-days", "1", "--json");
            Assert.Equal(0, pruneCode);
            using (JsonDocument document = JsonDocument.Parse(pruneOut))
            {
                Assert.Equal(1, document.RootElement.GetProperty("result").GetProperty("removedEntries").GetInt32());
            }
            Assert.False(manager.TryRead(scoped, out _));
            Assert.True(manager.TryRead(other, out _));

            (int clearCode, string clearOut, _) = await RunAsync(
                "cache", "clear", "--cache-dir", cacheRoot, "--namespace", "shader/compiled");
            Assert.Equal(0, clearCode);
            Assert.Contains("Namespace: cache://shader/compiled", clearOut);
            Assert.Contains("Removed: 1 entries", clearOut);
            Assert.False(manager.TryRead(other, out _));

            (int invalidCode, string invalidOut, _) = await RunAsync(
                "cache", "stats", "--cache-dir", cacheRoot, "--namespace", "package/artifacts:stream", "--json");
            Assert.Equal(1, invalidCode);
            Assert.Contains("cache.invalid-uri", invalidOut);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
