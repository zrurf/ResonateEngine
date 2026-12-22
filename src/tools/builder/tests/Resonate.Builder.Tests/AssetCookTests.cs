using System.Text;
using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class AssetCookTests
{
    private const string MaterialSource = """
        <material name="builder_material" version="1">
          <shader model="surface_unlit" module="builder_cook"/>
          <parameters>
            <parameter name="baseColor" type="color" value="0.2 0.4 0.6 1"/>
          </parameters>
        </material>
        """;

    private const string MaterialManifest = """
        {
          "schema": 1,
          "jobs": [
            {
              "id": "builder_material",
              "type": "material",
              "source": "assets/builder_material.rmat",
              "output": "builder_material.rasset"
            }
          ]
        }
        """;

    private static string CreateTempProject()
    {
        string root = Path.Combine(Path.GetTempPath(), $"resonate-asset-cook-{Guid.NewGuid():N}");
        Directory.CreateDirectory(root);
        File.WriteAllText(
            Path.Combine(root, "resonate.toml"),
            """
            schema = 1

            [project]
            name = "AssetCookDemo"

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
        string[] files = Directory.GetFiles(directory, "*.rblob");
        Assert.NotEmpty(files);
        return files;
    }

    private static bool ContentContains(string contentDirectory, byte[] artifactBytes)
    {
        foreach (string file in BlobFiles(contentDirectory))
        {
            if (File.ReadAllBytes(file).AsSpan().IndexOf(artifactBytes) >= 0)
            {
                return true;
            }
        }
        return false;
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

    [Fact]
    public async Task MaterialManifestCooksCacheableRassetAndRestoresOutput()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/builder_material.rmat", MaterialSource);
            Write(root, "assets.json", MaterialManifest);
            string outputDirectory = Path.Combine(root, "out");
            string cacheDirectory = Path.Combine(root, ".build", "asset-cache");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = outputDirectory,
                CacheDirectory = cacheDirectory,
            };

            AssetCookReport first = await AssetCookService.CookAsync(root, "assets.json", options);
            Assert.True(
                first.Succeeded,
                string.Join("; ", first.Diagnostics.Select(diagnostic => diagnostic.Message)));
            AssetCookJobResult firstResult = first.ByJob["builder_material"];
            Assert.False(firstResult.CacheHit);
            Assert.Equal(AssetCookService.MaterialKindId, firstResult.KindId);
            Assert.Equal(AssetCookService.MaterialFormatId, firstResult.FormatId);
            Assert.Equal(AssetCookService.FormatVersion, firstResult.FormatVersion);
            PackageArtifact artifact = Assert.IsType<PackageArtifact>(firstResult.Artifact);
            Assert.Equal("builder_material.rasset", artifact.RelativePath);
            Assert.True(File.Exists(artifact.FullPath));
            Assert.NotEqual(0UL, firstResult.AssetId);
            Assert.NotNull(firstResult.ContentBlake3);
            Assert.Equal(64, firstResult.ContentBlake3!.Length);
            Assert.Equal(
                Path.Combine(outputDirectory, "content"),
                first.ContentDirectory);
            Assert.True(File.Exists(first.CatalogPath));
            Assert.Equal("assets.rscat", Path.GetFileName(first.CatalogPath));
            byte[] catalogBytes = File.ReadAllBytes(first.CatalogPath);
            Assert.Equal("RSCAT\0\0\0", Encoding.ASCII.GetString(catalogBytes, 0, 8));
            Assert.Equal(1u, BitConverter.ToUInt32(catalogBytes, 8));
            byte[] bytes = File.ReadAllBytes(artifact.FullPath);
            Assert.True(ContentContains(first.ContentDirectory, bytes));
            Assert.Equal(Encoding.ASCII.GetBytes("RASSET\0\0"), bytes[..8]);
            Assert.Equal(1u, BitConverter.ToUInt32(bytes, 8));
            Assert.Equal(128u, BitConverter.ToUInt32(bytes, 12));
            Assert.Equal(1u, BitConverter.ToUInt32(bytes, 20));
            Assert.Equal("resonate.material", Encoding.ASCII.GetString(bytes, 24, 17));
            Assert.Equal(0, bytes[41]);
            Assert.Equal((ulong)(bytes.Length - 128), BitConverter.ToUInt64(bytes, 88));

            File.Delete(artifact.FullPath);
            AssetCookReport second = await AssetCookService.CookAsync(root, "assets.json", options);
            Assert.True(second.Succeeded);
            AssetCookJobResult secondResult = second.ByJob["builder_material"];
            Assert.True(secondResult.CacheHit);
            PackageArtifact restored = Assert.IsType<PackageArtifact>(secondResult.Artifact);
            Assert.Equal(bytes, File.ReadAllBytes(restored.FullPath));
            Assert.Equal(firstResult.CacheKey, secondResult.CacheKey);
            Assert.Equal(firstResult.AssetId, secondResult.AssetId);
            Assert.Equal(firstResult.ContentBlake3, secondResult.ContentBlake3);
            Assert.True(File.Exists(second.CatalogPath));
            Assert.True(ContentContains(second.ContentDirectory, bytes));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CliAssetsCookSupportsJsonAndProtocolEvents()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/builder_material.rmat", MaterialSource);
            Write(root, "assets.json", MaterialManifest);
            string outputDirectory = Path.Combine(root, "out");
            string cacheDirectory = Path.Combine(root, ".build", "asset-cache");
            using StringWriter stdout = new();
            using StringWriter stderr = new();
            int code = await BuilderCli.RunAsync(
                [
                    "assets",
                    "cook",
                    "--project",
                    root,
                    "--manifest",
                    "assets.json",
                    "--worker",
                    worker,
                    "--out",
                    outputDirectory,
                    "--cache-dir",
                    cacheDirectory,
                    "--json",
                ],
                stdout,
                stderr);
            Assert.Equal(0, code);
            Assert.Equal(string.Empty, stderr.ToString());
            using JsonDocument document = JsonDocument.Parse(stdout.ToString());
            Assert.Equal("assets.cook", document.RootElement.GetProperty("command").GetString());
            Assert.True(document.RootElement.GetProperty("succeeded").GetBoolean());
            JsonElement job = document.RootElement.GetProperty("jobs")[0];
            Assert.Equal("builder_material", job.GetProperty("jobId").GetString());
            Assert.Equal("resonate.material", job.GetProperty("kindId").GetString());
            Assert.Equal("resonate.material", job.GetProperty("formatId").GetString());
            Assert.Equal(1, job.GetProperty("formatVersion").GetInt32());
            Assert.False(job.GetProperty("cacheHit").GetBoolean());
            Assert.Equal(
                "builder_material.rasset",
                job.GetProperty("artifacts")[0].GetProperty("path").GetString());
            Assert.True(job.GetProperty("assetId").GetUInt64() != 0);
            Assert.Equal(64, job.GetProperty("contentBlake3").GetString()!.Length);
            Assert.True(File.Exists(document.RootElement.GetProperty("catalogPath").GetString()!));

            stdout.GetStringBuilder().Clear();
            stderr.GetStringBuilder().Clear();
            code = await BuilderCli.RunAsync(
                [
                    "assets",
                    "cook",
                    "--project",
                    root,
                    "--manifest",
                    "assets.json",
                    "--worker",
                    worker,
                    "--out",
                    outputDirectory,
                    "--cache-dir",
                    cacheDirectory,
                    "--json",
                ],
                stdout,
                stderr);
            Assert.Equal(0, code);
            using (JsonDocument cached = JsonDocument.Parse(stdout.ToString()))
            {
                Assert.True(
                    cached.RootElement
                        .GetProperty("jobs")[0]
                        .GetProperty("cacheHit")
                        .GetBoolean());
            }

            StringWriter eventOutput = new();
            StringWriter eventError = new();
            code = await BuilderCli.RunAsync(
                [
                    "assets",
                    "cook",
                    "--project",
                    root,
                    "--manifest",
                    "assets.json",
                    "--worker",
                    worker,
                    "--out",
                    outputDirectory,
                    "--cache-dir",
                    cacheDirectory,
                    "--events",
                ],
                eventOutput,
                eventError);
            Assert.Equal(0, code);
            Assert.Equal(string.Empty, eventError.ToString());
            List<SubprocessEvent> events = [];
            foreach (string line in eventOutput.ToString().Split('\n', StringSplitOptions.RemoveEmptyEntries))
            {
                Assert.True(
                    SubprocessProtocol.TryParseLine(line.Trim(), out SubprocessEvent? parsed, out string? error),
                    error);
                events.Add(parsed!);
            }
            Assert.Contains(events, item => item.Type == SubprocessEventType.Started);
            Assert.Contains(events, item => item.Type == SubprocessEventType.Progress);
            Assert.Contains(events, item => item.Type == SubprocessEventType.Artifact);
            Assert.Equal(SubprocessEventType.Result, events[^1].Type);
            Assert.True(events[^1].Succeeded);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task RegisteredAssetCookTaskRunsPipelineAndPublishesReport()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/builder_material.rmat", MaterialSource);
            Write(root, "assets.json", MaterialManifest);
            string outputDirectory = Path.Combine(root, "out");
            string cacheDirectory = Path.Combine(root, ".build", "asset-cache");
            string contentDirectory = Path.Combine(root, "content");
            TaskRegistry registry = new();
            AssetCookService.RegisterTask(registry);
            Assert.Contains(
                registry.TaskUris,
                uri => string.Equals(uri.ToString(), AssetCookTask.Uri, StringComparison.Ordinal));
            ConfigMap config = new();
            config.Set(AssetCookTask.ProjectKey, root);
            config.Set(AssetCookTask.ManifestKey, "assets.json");
            config.Set(AssetCookTask.OutputKey, outputDirectory);
            config.Set(AssetCookTask.CacheDirectoryKey, cacheDirectory);
            config.Set(AssetCookTask.ContentDirectoryKey, contentDirectory);
            config.Set(AssetCookTask.WorkerKey, worker);

            TaskExecutionReport first = await registry.ExecuteAsync(AssetCookTask.Uri, config);
            Assert.True(
                first.Succeeded,
                string.Join("; ", first.Diagnostics.Select(diagnostic => diagnostic.Message)));
            TaskExecutionResult taskResult = Assert.Single(first.Results);
            Assert.Equal(TaskStatus.Succeeded, taskResult.Status);
            Assert.Equal(AssetCookTask.PipelineId, taskResult.Report?.PipelineId);
            Assert.NotNull(taskResult.Outputs);
            Assert.True(taskResult.Outputs!.TryGetValue(AssetCookTask.ReportKey, out object? reportValue));
            AssetCookReport report = Assert.IsType<AssetCookReport>(reportValue);
            Assert.True(report.Succeeded);
            AssetCookJobResult job = Assert.Single(report.Results);
            Assert.False(job.CacheHit);
            Assert.True(File.Exists(job.Artifact!.FullPath));
            Assert.Equal(Path.GetFullPath(contentDirectory), report.ContentDirectory);
            Assert.True(File.Exists(report.CatalogPath));

            TaskExecutionReport second = await registry.ExecuteAsync(AssetCookTask.Uri, config);
            Assert.True(second.Succeeded);
            AssetCookReport cachedReport = Assert.IsType<AssetCookReport>(
                second.Results[0].Outputs![AssetCookTask.ReportKey]);
            Assert.True(Assert.Single(cachedReport.Results).CacheHit);

            TaskExecutionReport invalid = await registry.ExecuteAsync(AssetCookTask.Uri, new ConfigMap());
            Assert.False(invalid.Succeeded);
            Assert.Equal("config.schema-invalid", Assert.Single(invalid.Results).ErrorCode);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ManifestDependenciesProduceCatalogAndRejectUnknownOrSelfDependencies()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/base.rmat", MaterialSource.Replace("builder_material", "base_material"));
            Write(root, "assets/derived.rmat", MaterialSource.Replace("builder_material", "derived_material"));
            Write(root, "deps.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "base_material",
                      "type": "material",
                      "source": "assets/base.rmat",
                      "output": "base_material.rasset"
                    },
                    {
                      "id": "derived_material",
                      "type": "material",
                      "source": "assets/derived.rmat",
                      "output": "derived_material.rasset",
                      "dependencies": ["base_material"]
                    }
                  ]
                }
                """);
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = Path.Combine(root, "out"),
            };
            AssetCookReport report = await AssetCookService.CookAsync(root, "deps.json", options);
            Assert.True(
                report.Succeeded,
                string.Join("; ", report.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(2, report.Results.Count);
            Assert.True(File.Exists(report.CatalogPath));
            Assert.NotEmpty(BlobFiles(report.ContentDirectory));

            Write(root, "unknown_dep.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "orphan",
                      "type": "material",
                      "source": "assets/base.rmat",
                      "output": "orphan.rasset",
                      "dependencies": ["missing_job"]
                    }
                  ]
                }
                """);
            BuilderException unknown = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookService.CookAsync(root, "unknown_dep.json", options));
            Assert.Equal("asset-cook.job-dependency-unknown", unknown.Code);

            Write(root, "self_dep.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "selfish",
                      "type": "material",
                      "source": "assets/base.rmat",
                      "output": "selfish.rasset",
                      "dependencies": ["selfish"]
                    }
                  ]
                }
                """);
            BuilderException self = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookService.CookAsync(root, "self_dep.json", options));
            Assert.Equal("asset-cook.job-dependency-cycle", self.Code);

            Write(root, "cycle_dep.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "first",
                      "type": "material",
                      "source": "assets/base.rmat",
                      "output": "first.rasset",
                      "dependencies": ["second"]
                    },
                    {
                      "id": "second",
                      "type": "material",
                      "source": "assets/derived.rmat",
                      "output": "second.rasset",
                      "dependencies": ["first"]
                    }
                  ]
                }
                """);
            BuilderException cycle = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookService.CookAsync(root, "cycle_dep.json", options));
            Assert.Equal("asset-cook.job-dependency-cycle", cycle.Code);
            Assert.Contains("first", cycle.Message);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task MeshManifestCooksRawMeshRassetAndPublishesCatalog()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/triangle.mesh.json", """
                {
                  "vertices": [
                    {"position": [0.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [0.0, 0.0]},
                    {"position": [1.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [1.0, 0.0]},
                    {"position": [0.0, 1.0, 0.0], "normal": [0.0, 0.0, 1.0], "uv": [0.0, 1.0]}
                  ],
                  "indices": [0, 1, 2]
                }
                """);
            Write(root, "mesh.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "triangle",
                      "type": "mesh",
                      "source": "assets/triangle.mesh.json",
                      "output": "triangle.rasset"
                    }
                  ]
                }
                """);
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = Path.Combine(root, "out"),
            };
            AssetCookReport report = await AssetCookService.CookAsync(root, "mesh.json", options);
            Assert.True(
                report.Succeeded,
                string.Join("; ", report.Diagnostics.Select(diagnostic => diagnostic.Message)));
            AssetCookJobResult result = Assert.Single(report.Results);
            Assert.Equal(AssetCookService.MeshKindId, result.KindId);
            Assert.Equal("resonate.mesh", result.KindId);
            Assert.Equal(AssetCookService.MeshFormatId, result.FormatId);
            Assert.Equal("resonate.mesh.raw", result.FormatId);
            byte[] bytes = File.ReadAllBytes(result.Artifact!.FullPath);
            Assert.Equal("RASSET\0\0", Encoding.ASCII.GetString(bytes, 0, 8));
            Assert.Equal("resonate.mesh.raw", Encoding.ASCII.GetString(bytes, 24, 17));
            Assert.Equal("RMSH\0\0\0\0", Encoding.ASCII.GetString(bytes, 128, 8));
            Assert.True(File.Exists(report.CatalogPath));
            Assert.NotEmpty(BlobFiles(report.ContentDirectory));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task PngManifestPublishesSelfDescribingContainerToContentAndCatalog()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            byte[] png = Convert.FromHexString(
                "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8efa0f01f000600025f34cd40c00000000049454e44ae426082");
            Directory.CreateDirectory(Path.Combine(root, "assets"));
            File.WriteAllBytes(Path.Combine(root, "assets", "pixel.png"), png);
            Write(root, "png.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "pixel",
                      "type": "png",
                      "source": "assets/pixel.png",
                      "output": "pixel.png"
                    }
                  ]
                }
                """);
            string output = Path.Combine(root, "out");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = output,
            };
            AssetCookReport report = await AssetCookService.CookAsync(root, "png.json", options);
            Assert.True(
                report.Succeeded,
                string.Join("; ", report.Diagnostics.Select(diagnostic => diagnostic.Message)));
            AssetCookJobResult result = Assert.Single(report.Results);
            Assert.Equal(AssetCookService.PngKindId, result.KindId);
            Assert.Equal("resonate.texture2d", result.KindId);
            Assert.Equal(AssetCookService.PngFormatId, result.FormatId);
            Assert.Equal("resonate.image.png", result.FormatId);
            Assert.Equal("pixel.png", result.Output);
            byte[] published = File.ReadAllBytes(Path.Combine(output, "pixel.png"));
            Assert.Equal(png, published);
            Assert.NotEqual("RASSET\0\0"u8.ToArray(), published[..8]);
            Assert.True(ContentContains(report.ContentDirectory, png));
            Assert.True(File.Exists(report.CatalogPath));
            byte[] catalog = File.ReadAllBytes(report.CatalogPath);
            Assert.Equal("RSCAT\0\0\0"u8.ToArray(), catalog[..8]);

            AssetCookReport cached = await AssetCookService.CookAsync(root, "png.json", options);
            Assert.True(cached.Succeeded);
            Assert.True(Assert.Single(cached.Results).CacheHit);
            Assert.Equal(png, File.ReadAllBytes(Path.Combine(output, "pixel.png")));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ManifestValidationRejectsUnsafeOrIncompleteJobs()
    {
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/builder_material.rmat", MaterialSource);
            Write(root, "escape.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "escape",
                      "type": "material",
                      "source": "../outside.rmat",
                      "output": "escape.rasset"
                    }
                  ]
                }
                """);
            BuilderException escape = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookService.CookAsync(root, "escape.json"));
            Assert.Equal("asset-cook.source-invalid", escape.Code);

            Write(root, "missing_entry.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "bad_shader",
                      "type": "shader",
                      "source": "assets/builder_material.rmat",
                      "output": "bad_shader.rasset",
                      "module": "m",
                      "stage": "vertex"
                    }
                  ]
                }
                """);
            BuilderException missingField = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookService.CookAsync(root, "missing_entry.json"));
            Assert.Equal("asset-cook.manifest-field", missingField.Code);

            Write(root, "bad_output.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "bad_output",
                      "type": "material",
                      "source": "assets/builder_material.rmat",
                      "output": "bad_output.rmatc"
                    }
                  ]
                }
                """);
            BuilderException extension = await Assert.ThrowsAsync<BuilderException>(
                () => AssetCookService.CookAsync(root, "bad_output.json"));
            Assert.Equal("asset-cook.output-extension", extension.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task TextureManifestCooksRawTextureAndCacheTracksPixelFile()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            File.WriteAllBytes(
                Path.Combine(root, "assets", "pixels.rgba"),
                [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]);
            Write(root, "assets/sample.texture.json", """
                {"width":2,"height":2,"format":"rgba8unorm","pixels":"pixels.rgba"}
                """);
            Write(root, "texture.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "sample_texture",
                      "type": "texture",
                      "source": "assets/sample.texture.json",
                      "output": "sample_texture.rasset"
                    }
                  ]
                }
                """);
            string outputDirectory = Path.Combine(root, "out");
            string cacheDirectory = Path.Combine(root, ".build", "asset-cache");
            AssetCookOptions options = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = outputDirectory,
                CacheDirectory = cacheDirectory,
            };

            AssetCookReport first = await AssetCookService.CookAsync(root, "texture.json", options);
            Assert.True(
                first.Succeeded,
                string.Join("; ", first.Diagnostics.Select(diagnostic => diagnostic.Message)));
            AssetCookJobResult firstResult = first.ByJob["sample_texture"];
            Assert.Equal(AssetCookJobType.Texture, firstResult.Type);
            Assert.Equal(AssetCookService.PngKindId, firstResult.KindId);
            Assert.Equal(AssetCookService.TextureFormatId, firstResult.FormatId);
            Assert.Equal(AssetCookService.FormatVersion, firstResult.FormatVersion);
            Assert.False(firstResult.CacheHit);
            Assert.NotNull(firstResult.Artifact);
            byte[] firstBytes = File.ReadAllBytes(firstResult.Artifact!.FullPath);
            Assert.Equal("RASSET\0\0"u8.ToArray(), firstBytes[..8]);
            Assert.True(ContentContains(first.ContentDirectory, firstBytes));

            AssetCookReport cached = await AssetCookService.CookAsync(root, "texture.json", options);
            Assert.True(cached.Succeeded);
            Assert.True(cached.ByJob["sample_texture"].CacheHit);
            Assert.Equal(
                firstResult.ContentBlake3,
                cached.ByJob["sample_texture"].ContentBlake3);

            File.WriteAllBytes(
                Path.Combine(root, "assets", "pixels.rgba"),
                [10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255]);
            AssetCookReport changed = await AssetCookService.CookAsync(root, "texture.json", options);
            Assert.True(changed.Succeeded);
            AssetCookJobResult changedResult = changed.ByJob["sample_texture"];
            Assert.False(changedResult.CacheHit);
            Assert.NotEqual(firstResult.ContentBlake3, changedResult.ContentBlake3);
            Assert.NotEqual(firstResult.CacheKey, changedResult.CacheKey);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ExplicitCatalogPathsAllowMultipleCatalogsInOneContentRoot()
    {
        string? worker = FindCookWorker();
        if (worker is null)
        {
            return;
        }
        string root = CreateTempProject();
        try
        {
            Write(root, "assets/base.rmat", MaterialSource.Replace("builder_material", "base_material"));
            Write(root, "assets/dlc.rmat", MaterialSource.Replace("builder_material", "dlc_material"));
            Write(root, "base.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "base_material",
                      "type": "material",
                      "source": "assets/base.rmat",
                      "output": "base_material.rasset"
                    }
                  ]
                }
                """);
            Write(root, "dlc.json", """
                {
                  "schema": 1,
                  "jobs": [
                    {
                      "id": "dlc_material",
                      "type": "material",
                      "source": "assets/dlc.rmat",
                      "output": "dlc_material.rasset"
                    }
                  ]
                }
                """);
            string output = Path.Combine(root, "out");
            string content = Path.Combine(root, "custom-content");
            string baseCatalog = Path.Combine(content, "base.rscat");
            string dlcCatalog = Path.Combine(content, "dlc.snow.rscat");

            AssetCookOptions baseOptions = new()
            {
                WorkerExecutable = worker,
                OutputDirectory = output,
                ContentDirectory = content,
                CatalogPath = baseCatalog,
            };
            AssetCookOptions dlcOptions = baseOptions with { CatalogPath = dlcCatalog };

            AssetCookReport baseReport = await AssetCookService.CookAsync(root, "base.json", baseOptions);
            AssetCookReport dlcReport = await AssetCookService.CookAsync(root, "dlc.json", dlcOptions);
            Assert.True(
                baseReport.Succeeded,
                string.Join("; ", baseReport.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.True(
                dlcReport.Succeeded,
                string.Join("; ", dlcReport.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(Path.GetFullPath(content), baseReport.ContentDirectory);
            Assert.Equal(Path.GetFullPath(baseCatalog), baseReport.CatalogPath);
            Assert.Equal(Path.GetFullPath(dlcCatalog), dlcReport.CatalogPath);
            Assert.True(File.Exists(baseCatalog));
            Assert.True(File.Exists(dlcCatalog));
            Assert.False(File.Exists(Path.Combine(content, "catalog.rscat")));
            Assert.True(ContentContains(content, File.ReadAllBytes(baseReport.Results[0].Artifact!.FullPath)));
            Assert.True(ContentContains(content, File.ReadAllBytes(dlcReport.Results[0].Artifact!.FullPath)));
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
