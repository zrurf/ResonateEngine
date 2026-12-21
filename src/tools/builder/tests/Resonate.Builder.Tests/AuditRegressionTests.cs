using Xunit;

namespace Resonate.Builder.Tests;

public class AuditRegressionTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-audit-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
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
    public void GlobPreservesLeadingDotsAndArtifactsAreExcludedFromInputs()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, ".env", "secret");
            Write(root, "visible.txt", "visible");
            IReadOnlyList<PackageArtifact> collected = PackageArtifactUtilities.CollectFiles(
                root,
                ["*.env"],
                [],
                defaultIgnoreDirectories: false);
            PackageArtifact artifact = Assert.Single(collected);
            Assert.Equal(".env", artifact.RelativePath);

            ProjectManifest project = new(
                root,
                Path.Combine(root, "resonate.toml"),
                "Audit",
                null,
                [],
                [],
                null,
                null,
                new Dictionary<string, IReadOnlyList<string>>(StringComparer.Ordinal),
                []);
            string manifestPath = Path.Combine(root, "pkg", "resonate.package.toml");
            Write(root, "pkg/resonate.package.toml", "schema = 1\n");
            Write(root, "pkg/out.txt", "first");
            PackageManifest package = new("pkg", "pkg", [])
            {
                ManifestPath = manifestPath,
                Cache = new PackageCacheSpec(true, "content", ["out.txt"], []),
                Artifacts = new PackageArtifactSpec(["out.txt"], []),
            };
            string first = PackageArtifactUtilities.ComputePackageInputHash(
                project,
                package,
                new PackageBuildOptions());
            Write(root, "pkg/out.txt", "second-version");
            string second = PackageArtifactUtilities.ComputePackageInputHash(
                project,
                package,
                new PackageBuildOptions());
            Assert.Equal(first, second);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public void CheckAndPlanIgnoreDisabledModulesButValidateEnabledModuleSelection()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "ModuleAudit"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["active"]
                """);
            Write(root, "packages/active/resonate.package.toml", """
                schema = 1
                [package]
                name = "active"
                dependencies = []
                [module]
                id = "active"
                version = "1.0.0"
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-module"
                project = "Active.csproj"
                """);
            Write(root, "packages/disabled-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "disabled-a"
                dependencies = ["missing-package"]
                [module]
                id = "disabled"
                version = "1.0.0"
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-module"
                project = "DisabledA.csproj"
                """);
            Write(root, "packages/disabled-b/resonate.package.toml", """
                schema = 1
                [package]
                name = "disabled-b"
                dependencies = []
                [module]
                id = "disabled"
                version = "1.0.0"
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-module"
                project = "DisabledB.csproj"
                """);

            PackageCheckResult check = PackageBuildService.Check(root);
            Assert.True(
                check.Succeeded,
                string.Join("; ", check.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(["active"], check.Packages.Select(package => package.Name).ToArray());
            Assert.Equal([["active"]], check.Waves.Select(wave => wave.ToArray()).ToArray());

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "ModuleAudit"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["disabled"]
                """);
            BuilderException duplicate = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.duplicate-id", duplicate.Code);

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "ModuleAudit"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["ghost"]
                """);
            BuilderException unknown = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.unknown", unknown.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CheckReportsUnsupportedCacheStrategyAndPlanStillFailsWithCacheDisabled()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "CacheAudit"
                [packages]
                include = ["packages"]
                """);
            Write(root, "packages/a/resonate.package.toml", """
                schema = 1
                [package]
                name = "a"
                [build]
                tool = "command"
                command = "dotnet"
                args = ["--version"]
                [build.artifacts]
                include = ["out.txt"]
                [build.cache]
                strategy = "bogus"
                """);
            Write(root, "packages/a/out.txt", "artifact");

            PackageCheckResult check = PackageBuildService.Check(root);
            Assert.False(check.Succeeded);
            Assert.Contains(
                check.Diagnostics,
                diagnostic => diagnostic.Code == "package.cache-strategy-unsupported");

            PackageBuildPlan plan = await PackageBuildService.PlanAsync(
                root,
                new PackageBuildOptions { EnableCache = false });
            Assert.False(plan.Succeeded);
            Assert.Contains(
                plan.Diagnostics,
                diagnostic => diagnostic.Code == "package.cache-strategy-unsupported");
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task EmptyArtifactCollectionFailsThePackage()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "EmptyArtifacts"
                [packages]
                include = ["packages"]
                """);
            Write(root, "packages/a/resonate.package.toml", """
                schema = 1
                [package]
                name = "a"
                [build]
                tool = "command"
                command = "dotnet"
                args = ["--version"]
                [build.artifacts]
                include = ["missing.txt"]
                """);
            PackageBuildReport report = await PackageBuildService.BuildAsync(root);
            Assert.False(report.Succeeded);
            PackageBuildResult result = report.ByPackage["a"];
            Assert.Equal(PackageBuildStatus.Failed, result.Status);
            Assert.Equal("package.no-artifacts", result.ErrorCode);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public void AppBundleRejectsOverlappingSourcesAndLeavesThemIntact()
    {
        string root = CreateTempDirectory();
        try
        {
            string managed = Path.Combine(root, "managed");
            Directory.CreateDirectory(managed);
            Write(root, "managed/Game.dll", "game");
            Write(root, "managed/Game.runtimeconfig.json", "{}");
            AppBundleOptions options = new()
            {
                RuntimePackRoot = Path.Combine(root, "runtime-pack"),
                Rid = "win-x64",
                Tfm = "net11.0",
                ManagedAppDirectory = managed,
                DestinationDirectory = managed,
                EntryAssembly = "Game.dll",
            };
            BuilderException overlap = Assert.Throws<BuilderException>(
                () => AppBundleStager.Stage(options));
            Assert.Equal("bundle.path-overlap", overlap.Code);
            Assert.True(File.Exists(Path.Combine(managed, "Game.dll")));
            Assert.True(File.Exists(Path.Combine(managed, "Game.runtimeconfig.json")));

            AppBundleOptions nestedDestination = options with
            {
                DestinationDirectory = Path.Combine(managed, "bundle"),
            };
            BuilderException nested = Assert.Throws<BuilderException>(
                () => AppBundleStager.Stage(nestedDestination));
            Assert.Equal("bundle.path-overlap", nested.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
