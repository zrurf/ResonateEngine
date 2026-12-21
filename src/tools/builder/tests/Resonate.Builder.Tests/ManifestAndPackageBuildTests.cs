using Xunit;

namespace Resonate.Builder.Tests;

public class ManifestAndPackageBuildTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    [Fact]
    public void WorkspaceLoaderDiscoversPackagesAndParsesGenericBuildDeclarations()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1

                [project]
                name = "Demo"
                version = "0.1.0"

                [packages]
                include = ["packages"]
                exclude = ["packages/ignored"]

                [build]
                default_profile = "dev"

                [modules]
                enabled = ["demo.a"]

                [build.plugins]
                rules = { project = "tools/Rules/Rules.csproj" }
                """);
            Write(root, "packages/a/resonate.package.toml", """
                schema = 1

                [package]
                name = "a"
                description = "command package"
                dependencies = []

                [build]
                tool = "command"
                command = "echo"
                args = ["hi"]
                env = { MODE = "release" }

                [build.cache]
                strategy = "content"
                inputs = ["src/**"]
                exclude = ["src/generated/**"]

                [build.artifacts]
                include = ["out/**"]
                exclude = ["out/**/*.tmp"]
                """);
            Write(root, "packages/b/resonate.package.toml", """
                schema = 1

                [package]
                name = "b"
                dependencies = ["a"]

                [build]
                tool = "builder"
                task = "csharp"

                [build.csharp]
                role = "contracts"
                project = "B.csproj"
                assembly_name = "Demo.B"
                configuration = "Release"

                [build.cache]
                inputs = ["src/**", "*.csproj"]
                """);
            Write(root, "packages/ignored/c/resonate.package.toml", """
                schema = 1
                [package]
                name = "c"
                [build]
                tool = "command"
                command = "echo"
                """);
            Write(root, "packages/a/bin/ignored-copy/resonate.package.toml", """
                schema = 1
                [package]
                name = "bin-copy"
                [build]
                tool = "command"
                command = "echo"
                """);

            ProjectWorkspace workspace = ManifestLoader.LoadWorkspace(root);
            Assert.Equal("Demo", workspace.Project.Name);
            Assert.Equal("0.1.0", workspace.Project.Version);
            Assert.Equal("dev", workspace.Project.DefaultProfile);
            Assert.Equal(["demo.a"], workspace.Project.EnabledModules);
            Assert.Single(workspace.Project.Plugins);
            Assert.Equal("rules", workspace.Project.Plugins[0].Name);
            Assert.Equal("tools/Rules/Rules.csproj", workspace.Project.Plugins[0].Project);
            Assert.Equal(["a", "b"], workspace.Packages.Select(package => package.Name).ToArray());
            Assert.Equal(2, workspace.PackagesGraph.PackageNames.Count());

            PackageManifest a = workspace.Packages.Single(package => package.Name == "a");
            Assert.Equal("packages/a", a.Path);
            Assert.Equal("command package", a.Description);
            Assert.NotNull(a.Build);
            Assert.Equal("command", a.Build.Tool);
            Assert.NotNull(a.Build.Command);
            Assert.Equal("echo", a.Build.Command.Command);
            Assert.Equal(["hi"], a.Build.Command.Args);
            Assert.Equal("release", a.Build.Command.Environment["MODE"]);
            Assert.Equal(["src/**"], a.Cache.Inputs);
            Assert.Equal(["src/generated/**"], a.Cache.Exclude);
            Assert.NotNull(a.Artifacts);
            Assert.Equal(["out/**"], a.Artifacts.Include);
            Assert.Equal(["out/**/*.tmp"], a.Artifacts.Exclude);

            PackageManifest b = workspace.Packages.Single(package => package.Name == "b");
            Assert.Equal("builder", b.Build!.Tool);
            Assert.Equal("csharp", b.Build.Task);
            Assert.NotNull(b.Build.CSharp);
            Assert.Equal(CSharpBuildRole.Contracts, b.Build.CSharp.Role);
            Assert.Equal("B.csproj", b.Build.CSharp.Project);
            Assert.Equal("Demo.B", b.Build.CSharp.AssemblyName);
            Assert.Equal("Release", b.Build.CSharp.Configuration);
            Assert.Equal(["a"], b.Dependencies);
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [Fact]
    public void ManifestLoaderRejectsMalformedUnknownAndInvalidConfigurations()
    {
        string root = CreateTempDirectory();
        try
        {
            string projectPath = Path.Combine(root, ManifestFileNames.Project);
            File.WriteAllText(projectPath, "schema = 1\n[project\nname = \"x\"");
            BuilderException parseError = Assert.Throws<BuilderException>(() => ManifestLoader.LoadProject(projectPath));
            Assert.Equal("manifest.toml-parse", parseError.Code);

            File.WriteAllText(projectPath, "schema = 1\n[project]\nname = \"Demo\"\nunknown = 1\n");
            BuilderException unknownKey = Assert.Throws<BuilderException>(() => ManifestLoader.LoadProject(projectPath));
            Assert.Equal("manifest.unknown-key", unknownKey.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "builder"
                """);
            BuilderException missingTask = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(Path.Combine(root, "pkg", ManifestFileNames.Package), root));
            Assert.Equal("manifest.missing-key", missingTask.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                dependencies = ["x", "x"]
                [build]
                tool = "command"
                command = "echo"
                """);
            BuilderException duplicateDependency = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(Path.Combine(root, "pkg", ManifestFileNames.Package), root));
            Assert.Equal("manifest.duplicate-value", duplicateDependency.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-module"
                project = "Pkg.csproj"
                """);
            BuilderException missingModule = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(Path.Combine(root, "pkg", ManifestFileNames.Package), root));
            Assert.Equal("manifest.missing-key", missingModule.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "invalid-role"
                project = "Pkg.csproj"
                """);
            BuilderException invalidRole = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(Path.Combine(root, "pkg", ManifestFileNames.Package), root));
            Assert.Equal("manifest.invalid-value", invalidRole.Code);

            Write(root, "pkg/resonate.package.toml", """
                schema = 1
                [package]
                name = "pkg"
                [build]
                tool = "command"
                command = "echo"
                [build.artifacts]
                include = ["../escape"]
                """);
            BuilderException invalidPattern = Assert.Throws<BuilderException>(() =>
                ManifestLoader.LoadPackage(Path.Combine(root, "pkg", ManifestFileNames.Package), root));
            Assert.Equal("manifest.invalid-pattern", invalidPattern.Code);

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "Demo"
                [packages]
                include = ["missing-dir"]
                """);
            BuilderException missingRoot = Assert.Throws<BuilderException>(() => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.package-root-missing", missingRoot.Code);
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [Fact]
    public async Task CommandPackagesRunThroughProcessRunnerWithArtifactsAndCache()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "CommandDemo"
                [packages]
                include = ["packages"]
                """);
            bool windows = OperatingSystem.IsWindows();
            string command = windows ? "cmd" : "/bin/sh";
            string[] args = windows
                ? ["/c", "echo %RESONATE_PACKAGE_NAME%> out\\result.txt"]
                : ["-c", "printf '%s' \"$RESONATE_PACKAGE_NAME\" > out/result.txt"];
            string argsToml = string.Join(", ", args.Select(ToTomlString));
            Directory.CreateDirectory(Path.Combine(root, "packages", "cmd", "out"));
            Write(root, "packages/cmd/resonate.package.toml", $"""
                schema = 1
                [package]
                name = "cmd"
                dependencies = []
                [build]
                tool = "command"
                command = {ToTomlString(command)}
                args = [{argsToml}]
                [build.cache]
                inputs = ["resonate.package.toml"]
                [build.artifacts]
                include = ["out/*.txt"]
                """);

            PackageBuildOptions options = new() { EnableCache = true };
            PackageBuildReport first = await PackageBuildService.BuildAsync(root, options);
            Assert.True(first.Succeeded, string.Join("\n", first.Diagnostics));
            PackageBuildResult cmdResult = first.ByPackage["cmd"];
            Assert.False(cmdResult.CacheHit);
            PackageArtifact artifact = Assert.Single(cmdResult.Artifacts);
            Assert.Equal("out/result.txt", artifact.RelativePath);
            Assert.Equal("cmd", File.ReadAllText(artifact.FullPath).Trim());

            string original = Path.Combine(root, "packages", "cmd", "out", "result.txt");
            File.Delete(original);
            PackageBuildReport second = await PackageBuildService.BuildAsync(root, options);
            Assert.True(second.Succeeded, string.Join("\n", second.Diagnostics));
            Assert.True(second.ByPackage["cmd"].CacheHit);
            Assert.False(File.Exists(original));
            string cached = File.ReadAllText(second.ByPackage["cmd"].Artifacts[0].FullPath).Trim();
            Assert.Equal("cmd", cached);

            Write(root, "packages/cmd/extra.txt", "changed");
            PackageBuildReport third = await PackageBuildService.BuildAsync(root, options);
            Assert.True(third.Succeeded, string.Join("\n", third.Diagnostics));
            // extra.txt is not tracked by inputs, so the cache entry remains valid.
            Assert.True(third.ByPackage["cmd"].CacheHit);

            Write(root, "packages/cmd/resonate.package.toml", File.ReadAllText(
                Path.Combine(root, "packages", "cmd", "resonate.package.toml")).Replace(
                "name = \"cmd\"",
                "name = \"cmd2\"",
                StringComparison.Ordinal));
            // Changing the package name invalidates the cache key.
            PackageBuildReport fourth = await PackageBuildService.BuildAsync(root, options);
            Assert.True(fourth.Succeeded, string.Join("\n", fourth.Diagnostics));
            PackageBuildResult renamed = fourth.Results.Single(result => result.Manifest.Name == "cmd2");
            Assert.False(renamed.CacheHit);
            Assert.Equal("cmd2", File.ReadAllText(renamed.Artifacts[0].FullPath).Trim());
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [Fact]
    public async Task CommandFailureIsReportedAndSkipsDependents()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "FailureDemo"
                [packages]
                include = ["packages"]
                """);
            bool windows = OperatingSystem.IsWindows();
            string command = windows ? "cmd" : "/bin/sh";
            string argsToml = windows ? "\"/c\", \"exit 7\"" : "\"-c\", \"exit 7\"";
            Write(root, "packages/fail/resonate.package.toml", $"""
                schema = 1
                [package]
                name = "fail"
                [build]
                tool = "command"
                command = {ToTomlString(command)}
                args = [{argsToml}]
                [build.artifacts]
                include = ["out/**"]
                """);
            Write(root, "packages/after/resonate.package.toml", """
                schema = 1
                [package]
                name = "after"
                dependencies = ["fail"]
                [build]
                tool = "command"
                command = "echo"
                [build.artifacts]
                include = ["out/**"]
                """);
            PackageBuildReport report = await PackageBuildService.BuildAsync(
                root,
                new PackageBuildOptions { EnableCache = false });
            Assert.False(report.Succeeded);
            Assert.Equal(PackageBuildStatus.Failed, report.ByPackage["fail"].Status);
            Assert.Equal("package.command-failed", report.ByPackage["fail"].ErrorCode);
            Assert.Equal(PackageBuildStatus.Skipped, report.ByPackage["after"].Status);
            Assert.Equal("package.dependency-failed", report.ByPackage["after"].ErrorCode);
            Assert.Contains(report.Diagnostics, diagnostic => diagnostic.Code == "package.command-failed");
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    private static string ToTomlString(string value) =>
        "\"" + value.Replace("\\", "\\\\", StringComparison.Ordinal).Replace("\"", "\\\"", StringComparison.Ordinal) + "\"";
}
