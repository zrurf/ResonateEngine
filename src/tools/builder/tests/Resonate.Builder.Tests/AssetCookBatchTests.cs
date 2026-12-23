using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class AssetCookBatchTests
{
    private const string MaterialSource = """
        <material name="batch_material" version="1">
          <shader model="surface_unlit" module="batch_cook"/>
          <parameters>
            <parameter name="baseColor" type="color" value="0.2 0.4 0.6 1"/>
          </parameters>
        </material>
        """;

    private static string Manifest(string jobId, string source) => $$"""
        {
          "schema": 1,
          "jobs": [
            {
              "id": "{{jobId}}",
              "type": "material",
              "source": "{{source}}",
              "output": "{{jobId}}.rasset"
            }
          ]
        }
        """;

    private static string CreateTempProject()
    {
        string root = Path.Combine(Path.GetTempPath(), $"resonate-asset-batch-{Guid.NewGuid():N}");
        Directory.CreateDirectory(root);
        File.WriteAllText(
            Path.Combine(root, "resonate.toml"),
            """
            schema = 1

            [project]
            name = "AssetCookBatchDemo"

            [packages]
            include = ["packages"]
            """);
        Directory.CreateDirectory(Path.Combine(root, "packages"));
        Directory.CreateDirectory(Path.Combine(root, "assets"));
        return root;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static string[] BlobFiles(string contentDirectory)
    {
        string directory = Path.Combine(contentDirectory, "blobs");
        Assert.True(Directory.Exists(directory), $"missing content blobs directory '{directory}'");
        return Directory.GetFiles(directory, "*.rblob");
    }

    private static string? FindCookWorker()
    {
        string? directory = AppContext.BaseDirectory;
        while (!string.IsNullOrEmpty(directory))
        {
            if (File.Exists(Path.Combine(directory, "Cargo.toml")))
            {
                string candidate = Path.Combine(
                    directory,
                    "target",
                    "debug",
                    OperatingSystem.IsWindows() ? "resonate-cook.exe" : "resonate-cook");
                if (File.Exists(candidate))
                {
                    return candidate;
                }
            }
            directory = Directory.GetParent(directory)?.FullName;
        }
        return null;
    }

    private static void DeleteDirectory(string path)
    {
        try
        {
            if (Directory.Exists(path))
            {
                Directory.Delete(path, recursive: true);
            }
        }
        catch (IOException)
        {
        }
    }

    private static void WriteEngineAndSampleManifests(string root)
    {
        Write(root, "assets/engine/engine.rmat", MaterialSource.Replace("batch_material", "engine_material"));
        Write(root, "assets/engine/engine.assets.json", Manifest("engine_material", "assets/engine/engine.rmat"));
        Write(root, "assets/samples/demo/demo.rmat", MaterialSource.Replace("batch_material", "demo_material"));
        Write(root, "assets/samples/demo/demo.assets.json", Manifest("demo_material", "assets/samples/demo/demo.rmat"));
    }

    private static void WriteEmbeddableManifests(string root)
    {
        Write(root, "assets/engine/engine.rmat", MaterialSource.Replace("batch_material", "engine_material"));
        Write(root, "assets/engine/extra.rmat", MaterialSource.Replace("batch_material", "extra_material"));
        Write(
            root,
            "assets/engine/engine.assets.json",
            """
            {
              "schema": 1,
              "jobs": [
                {
                  "id": "engine_material",
                  "type": "material",
                  "source": "assets/engine/engine.rmat",
                  "output": "engine_material.rasset",
                  "embedded": true
                },
                {
                  "id": "extra_material",
                  "type": "material",
                  "source": "assets/engine/extra.rmat",
                  "output": "extra_material.rasset"
                }
              ]
            }
            """);
        Write(root, "assets/samples/demo/demo.rmat", MaterialSource.Replace("batch_material", "demo_material"));
        Write(root, "assets/samples/demo/demo.assets.json", Manifest("demo_material", "assets/samples/demo/demo.rmat"));
    }

    [Fact]
    public async Task CookAllDiscoversManifestsAndSharesOneContentRoot()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            WriteEngineAndSampleManifests(root);
            string outputDirectory = Path.Combine(root, "out");
            string cacheDirectory = Path.Combine(root, ".build", "asset-cache");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = outputDirectory,
                CacheDirectory = cacheDirectory,
            };

            AssetCookBatchReport first = await AssetCookBatchService.CookAllAsync(root, null, options);
            Assert.True(
                first.Succeeded,
                string.Join("; ", first.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(2, first.ManifestPaths.Count);
            Assert.Equal("assets/engine/engine.assets.json", first.ManifestPaths[0]);
            Assert.Equal("assets/samples/demo/demo.assets.json", first.ManifestPaths[1]);
            Assert.Equal(2, first.Manifests.Count);
            Assert.Equal(2, first.Results.Count());
            string content = Path.GetFullPath(Path.Combine(outputDirectory, "content"));
            Assert.All(first.Manifests, report => Assert.Equal(content, report.ContentDirectory));
            string engineCatalog = Path.Combine(content, "engine.rscat");
            string demoCatalog = Path.Combine(content, "demo.rscat");
            Assert.True(File.Exists(engineCatalog));
            Assert.True(File.Exists(demoCatalog));
            Assert.NotEmpty(BlobFiles(content));

            AssetCookBatchReport second = await AssetCookBatchService.CookAllAsync(root, null, options);
            Assert.True(second.Succeeded);
            Assert.All(second.Results, result => Assert.True(result.CacheHit));

            Write(
                root,
                "assets/samples/demo/demo.rmat",
                MaterialSource
                    .Replace("batch_material", "demo_material")
                    .Replace("0.2 0.4 0.6 1", "0.3 0.5 0.7 1"));
            AssetCookBatchReport third = await AssetCookBatchService.CookAllAsync(root, null, options);
            Assert.True(third.Succeeded);
            Assert.Contains(third.Results, result => !result.CacheHit);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ExplicitManifestsRestrictCookAll()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            WriteEngineAndSampleManifests(root);
            string outputDirectory = Path.Combine(root, "out");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = outputDirectory,
                CacheDirectory = Path.Combine(root, ".build", "asset-cache"),
            };

            AssetCookBatchReport report = await AssetCookBatchService.CookAllAsync(
                root,
                ["assets/engine/engine.assets.json"],
                options);
            Assert.True(report.Succeeded);
            Assert.Single(report.Manifests);
            Assert.Single(report.ManifestPaths);
            Assert.Equal("assets/engine/engine.assets.json", report.ManifestPaths[0]);
            string content = Path.GetFullPath(Path.Combine(outputDirectory, "content"));
            Assert.True(File.Exists(Path.Combine(content, "engine.rscat")));
            Assert.False(File.Exists(Path.Combine(content, "demo.rscat")));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CookAllWithoutManifestsReportsManifestDiagnostic()
    {
        string root = CreateTempProject();
        try
        {
            BuilderException exception = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookBatchService.CookAllAsync(root));
            Assert.Equal("asset-cook.manifests", exception.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task EmbeddedOnlyCooksMarkedJobsAndSkipsUnmarkedManifests()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            WriteEmbeddableManifests(root);
            string outputDirectory = Path.Combine(root, "out");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = outputDirectory,
                CacheDirectory = Path.Combine(root, ".build", "asset-cache"),
                EmbeddedOnly = true,
            };

            AssetCookBatchReport report = await AssetCookBatchService.CookAllAsync(root, null, options);
            Assert.True(
                report.Succeeded,
                string.Join("; ", report.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Single(report.Manifests);
            AssetCookJobResult job = Assert.Single(report.Results);
            Assert.Equal("engine_material", job.JobId);
            Assert.Single(report.SkippedManifests);
            Assert.Equal("assets/samples/demo/demo.assets.json", report.SkippedManifests[0]);
            string content = Path.GetFullPath(Path.Combine(outputDirectory, "content"));
            Assert.True(File.Exists(Path.Combine(content, "engine.rscat")));
            Assert.False(File.Exists(Path.Combine(content, "demo.rscat")));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ExplicitJobFilterRestrictsJobsAndRejectsUnknownIds()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            WriteEmbeddableManifests(root);
            string outputDirectory = Path.Combine(root, "out");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = outputDirectory,
                CacheDirectory = Path.Combine(root, ".build", "asset-cache"),
                JobFilter = new HashSet<string>(["extra_material"], StringComparer.Ordinal),
            };

            AssetCookBatchReport report = await AssetCookBatchService.CookAllAsync(root, null, options);
            Assert.True(report.Succeeded);
            Assert.Equal("extra_material", Assert.Single(report.Results).JobId);
            Assert.Single(report.SkippedManifests);
            Assert.Equal("assets/samples/demo/demo.assets.json", report.SkippedManifests[0]);

            AssetCookOptions unknown = options with
            {
                JobFilter = new HashSet<string>(["missing_job"], StringComparer.Ordinal),
            };
            BuilderException exception = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookBatchService.CookAllAsync(root, null, unknown));
            Assert.Equal("asset-cook.filter-unknown", exception.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CliAssetsEmbedReportsSkippedManifests()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            WriteEmbeddableManifests(root);
            using StringWriter stdout = new();
            using StringWriter stderr = new();
            int code = await BuilderCli.RunAsync(
                [
                    "assets",
                    "embed",
                    "--project",
                    root,
                    "--out",
                    Path.Combine(root, "embedded"),
                    "--worker",
                    worker,
                    "--json",
                ],
                stdout,
                stderr,
                CancellationToken.None);
            Assert.Equal(0, code);
            Assert.Equal(string.Empty, stderr.ToString());
            using JsonDocument document = JsonDocument.Parse(stdout.ToString());
            JsonElement rootElement = document.RootElement;
            Assert.Equal("assets.embed", rootElement.GetProperty("command").GetString());
            Assert.True(rootElement.GetProperty("succeeded").GetBoolean());
            Assert.Equal(1, rootElement.GetProperty("summary").GetProperty("manifests").GetInt32());
            Assert.Equal(1, rootElement.GetProperty("summary").GetProperty("skipped").GetInt32());
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CliAssetsCookAllSupportsJson()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            WriteEngineAndSampleManifests(root);
            using StringWriter stdout = new();
            using StringWriter stderr = new();
            int code = await BuilderCli.RunAsync(
                [
                    "assets",
                    "cook-all",
                    "--project",
                    root,
                    "--out",
                    Path.Combine(root, "out"),
                    "--cache-dir",
                    Path.Combine(root, ".build", "asset-cache"),
                    "--worker",
                    worker,
                    "--json",
                ],
                stdout,
                stderr,
                CancellationToken.None);
            Assert.Equal(0, code);
            Assert.Equal(string.Empty, stderr.ToString());
            using JsonDocument document = JsonDocument.Parse(stdout.ToString());
            JsonElement rootElement = document.RootElement;
            Assert.Equal("assets.cook-all", rootElement.GetProperty("command").GetString());
            Assert.True(rootElement.GetProperty("succeeded").GetBoolean());
            Assert.Equal(2, rootElement.GetProperty("summary").GetProperty("manifests").GetInt32());
            Assert.Equal(2, rootElement.GetProperty("manifests").GetArrayLength());
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
