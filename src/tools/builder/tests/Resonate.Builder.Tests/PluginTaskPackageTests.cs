using Xunit;

namespace Resonate.Builder.Tests;

public class PluginTaskPackageTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-task-{Guid.NewGuid():N}");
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
    public async Task PackageBuildExecutesPluginTaskCollectsArtifactsAndCaches()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1

                [project]
                name = "TaskPackageDemo"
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
                        "task.plugin",
                        "1.0.0",
                        BuilderPluginApi.Version);

                    public void Register(BuilderPluginContext context)
                    {
                        DelegatePass pass = new(
                            "generate",
                            PassScope.Global,
                            ["package.root", "profile"],
                            ["task.result"],
                            [],
                            (passContext, cancellationToken) =>
                            {
                                cancellationToken.ThrowIfCancellationRequested();
                                string packageRoot = passContext.Blackboard.Get<string>("package.root");
                                string profile = passContext.Blackboard.Get<string>("profile");
                                string outputDirectory = Path.Combine(packageRoot, "out");
                                Directory.CreateDirectory(outputDirectory);
                                string content = $"profile={profile}\n";
                                File.WriteAllText(Path.Combine(outputDirectory, "generated.txt"), content);
                                passContext.Blackboard.Set("task.result", content);
                                return ValueTask.CompletedTask;
                            });
                        context.RegisterTask(new BuilderTask(
                            ResourceUri.Parse("task://demo/generate"),
                            Pipeline.Create("demo.generate", [pass])));
                    }
                }
                """);
            Write(root, "packages/demo/resonate.package.toml", """
                schema = 1

                [package]
                name = "demo"

                [build]
                tool = "task"
                task = "task://demo/generate"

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
            Assert.Equal("out/generated.txt", artifact.RelativePath);
            Assert.Equal("profile=dev\n", File.ReadAllText(artifact.FullPath));

            PackageBuildReport second = await PackageBuildService.BuildAsync(root, options);
            Assert.True(
                second.Succeeded,
                string.Join("; ", second.Diagnostics.Select(diagnostic => diagnostic.Message)));
            PackageBuildResult secondResult = second.ByPackage["demo"];
            Assert.True(secondResult.CacheHit);
            Assert.Equal(
                "out/generated.txt",
                Assert.Single(secondResult.Artifacts).RelativePath);

            PackageBuildPlan plan = await PackageBuildService.PlanAsync(root, options);
            Assert.True(
                plan.Succeeded,
                string.Join("; ", plan.Diagnostics.Select(diagnostic => diagnostic.Message)));
            PackagePlanEntry entry = Assert.IsType<PackagePlanEntry>(plan.Entry("demo"));
            Assert.Equal(PackagePlanCacheStatus.Hit, entry.Cache.Status);
            Assert.Equal(secondResult.CacheKey, entry.Cache.Key);
        }
        finally
        {
            DeleteDirectoryWithRetry(root);
        }
    }

    [Fact]
    public void ManifestToolTaskValidatesTaskUriAndArtifacts()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "task"
                [build.artifacts]
                include = ["out/**"]
                """);
            BuilderException missingTask = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(
                    Path.Combine(root, "pkg", ManifestFileNames.Package),
                    root));
            Assert.Equal("manifest.missing-key", missingTask.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "task"
                task = "demo.generate"
                [build.artifacts]
                include = ["out/**"]
                """);
            BuilderException aliasTask = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(
                    Path.Combine(root, "pkg", ManifestFileNames.Package),
                    root));
            Assert.Equal("manifest.invalid-value", aliasTask.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "task"
                task = "task://demo/generate"
                """);
            BuilderException missingArtifacts = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(
                    Path.Combine(root, "pkg", ManifestFileNames.Package),
                    root));
            Assert.Equal("manifest.missing-key", missingArtifacts.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "task"
                task = "TASK://demo/generate"
                [build.artifacts]
                include = ["out/**"]
                """);
            PackageManifest manifest = ManifestLoader.LoadPackage(
                Path.Combine(root, "pkg", ManifestFileNames.Package),
                root);
            Assert.Equal("task", manifest.Build!.Tool);
            Assert.Equal("task://demo/generate", manifest.Build.Task);
        }
        finally
        {
            DeleteDirectoryWithRetry(root);
        }
    }
}
