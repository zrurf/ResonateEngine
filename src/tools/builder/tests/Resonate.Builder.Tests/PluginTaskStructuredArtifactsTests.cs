using Xunit;

namespace Resonate.Builder.Tests;

public class PluginTaskStructuredArtifactsTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-structured-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static string EscapeXml(string value) =>
        value.Replace("&", "&amp;").Replace("<", "&lt;").Replace(">", "&gt;");

    private static void DeleteDirectoryWithRetry(string path)
    {
        for (int attempt = 0; attempt < 5; attempt++)
        {
            if (!Directory.Exists(path))
            {
                return;
            }
            try
            {
                Directory.Delete(path, recursive: true);
                return;
            }
            catch (Exception exception) when (
                exception is IOException or UnauthorizedAccessException
                && attempt < 4)
            {
                GC.Collect();
                GC.WaitForPendingFinalizers();
                GC.Collect();
                Thread.Sleep(50);
            }
        }
        if (Directory.Exists(path))
        {
            Directory.Delete(path, recursive: true);
        }
    }

    [Fact]
    public async Task PluginTaskCanReturnStructuredArtifactsWithoutGlobMatches()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1

                [project]
                name = "StructuredTaskDemo"
                version = "0.1.0"

                [packages]
                include = ["packages"]

                [build.plugins]
                tasks = { project = "tools/TaskPlugin/TaskPlugin.csproj" }
                """);
            string builderAssembly = typeof(IBuilderPlugin).Assembly.Location;
            Write(root, "tools/TaskPlugin/TaskPlugin.csproj", $"""
                <Project Sdk="Microsoft.NET.Sdk">
                  <PropertyGroup>
                    <TargetFramework>net11.0</TargetFramework>
                    <Nullable>enable</Nullable>
                    <ImplicitUsings>enable</ImplicitUsings>
                  </PropertyGroup>
                  <ItemGroup>
                    <Reference Include="Resonate.Builder">
                      <HintPath>{EscapeXml(builderAssembly)}</HintPath>
                    </Reference>
                  </ItemGroup>
                </Project>
                """);
            Write(root, "tools/TaskPlugin/PackageTaskPlugin.cs", """
                using Resonate.Builder;

                namespace TaskPlugin;

                public sealed class PackageTaskPlugin : IBuilderPlugin
                {
                    public BuilderPluginMetadata Metadata => new(
                        "task.plugin.structured",
                        "1.0.0",
                        BuilderPluginApi.Version);

                    public void Register(BuilderPluginContext context)
                    {
                        DelegatePass pass = new(
                            "generate",
                            PassScope.Global,
                            ["package.root"],
                            ["task.artifacts"],
                            [],
                            (passContext, cancellationToken) =>
                            {
                                cancellationToken.ThrowIfCancellationRequested();
                                string packageRoot = passContext.Blackboard.Get<string>("package.root");
                                string outputDirectory = Path.Combine(packageRoot, "structured");
                                Directory.CreateDirectory(outputDirectory);
                                File.WriteAllText(Path.Combine(outputDirectory, "result.txt"), "structured\n");
                                passContext.Blackboard.Set(
                                    "task.artifacts",
                                    new[] { "structured/result.txt" });
                                return ValueTask.CompletedTask;
                            });
                        context.RegisterTask(new BuilderTask(
                            ResourceUri.Parse("task://demo/generate-structured"),
                            Pipeline.Create("demo.generate-structured", [pass])));
                    }
                }
                """);
            Write(root, "packages/demo/resonate.package.toml", """
                schema = 1

                [package]
                name = "demo"

                [build]
                tool = "task"
                task = "task://demo/generate-structured"

                [build.cache]
                inputs = ["src/**"]

                [build.artifacts]
                include = ["out/**"]
                """);
            Write(root, "packages/demo/src/seed.txt", "seed\n");

            PackageBuildOptions options = new()
            {
                CommandTimeout = TimeSpan.FromSeconds(120),
            };
            PackageBuildReport first = await PackageBuildService.BuildAsync(root, options);
            Assert.True(
                first.Succeeded,
                string.Join("; ", first.Diagnostics.Select(diagnostic => diagnostic.Message)));
            PackageBuildResult firstResult = first.ByPackage["demo"];
            Assert.False(firstResult.CacheHit);
            PackageArtifact artifact = Assert.Single(firstResult.Artifacts);
            Assert.Equal("structured/result.txt", artifact.RelativePath);
            Assert.Equal("structured\n", File.ReadAllText(artifact.FullPath));
            Assert.Equal(PackageArtifactUtilities.Sha256File(artifact.FullPath), artifact.Sha256);

            PackageBuildReport second = await PackageBuildService.BuildAsync(root, options);
            Assert.True(
                second.Succeeded,
                string.Join("; ", second.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.True(second.ByPackage["demo"].CacheHit);
            Assert.Equal(
                "structured/result.txt",
                Assert.Single(second.ByPackage["demo"].Artifacts).RelativePath);
        }
        finally
        {
            DeleteDirectoryWithRetry(root);
        }
    }
}
