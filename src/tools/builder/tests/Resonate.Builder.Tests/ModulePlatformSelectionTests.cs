using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class ModulePlatformSelectionTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-platform-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static void DeleteDirectory(string path)
    {
        try
        {
            Directory.Delete(path, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    private static void WriteRustModule(
        string root,
        string packageName,
        string moduleId,
        string platformsToml,
        string crateName)
    {
        string cargoName = packageName.Replace('-', '_');
        Write(root, $"packages/{packageName}/Cargo.toml", $"""
            [package]
            name = "{packageName}"
            version = "0.1.0"
            edition = "2021"

            [lib]
            name = "{crateName}"
            path = "src/lib.rs"
            """);
        Write(root, $"packages/{packageName}/src/lib.rs", """
            pub fn register() {}
            """);
        Write(root, $"packages/{packageName}/resonate.package.toml", $"""
            schema = 1
            [package]
            name = "{packageName}"
            dependencies = []
            [module]
            id = "{moduleId}"
            version = "1.0.0"
            registration = "register"
            {platformsToml}
            [build]
            tool = "builder"
            task = "rust"
            [build.rust]
            manifest = "Cargo.toml"
            [build.cache]
            inputs = ["src/**", "Cargo.toml"]
            """);
    }

    [Fact]
    public async Task ModulePlatformsFilterSelectionAndEntryLinkedModules()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "PlatformDemo"
                [packages]
                include = ["packages"]
                """);
            if (OperatingSystem.IsWindows())
            {
                Write(root, ".cargo/config.toml", """
                    [target.x86_64-pc-windows-msvc]
                    linker = "rust-lld"
                    """);
            }
            WriteRustModule(root, "win-mod", "demo.win", "platforms = [\"windows\"]", "win_mod");
            WriteRustModule(root, "android-mod", "demo.android", "platforms = [\"android\"]", "android_mod");
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "platform_game"
                crate_type = "cdylib"
                [build.cache]
                inputs = ["resonate.package.toml"]
                """);

            PackageCheckResult windowsCheck = PackageBuildService.Check(
                root,
                new PackageBuildOptions { Platform = "win32" });
            Assert.True(
                windowsCheck.Succeeded,
                string.Join("; ", windowsCheck.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(
                ["entry", "win-mod"],
                windowsCheck.Packages.Select(package => package.Name).OrderBy(name => name, StringComparer.Ordinal).ToArray());

            PackageCheckResult androidCheck = PackageBuildService.Check(
                root,
                new PackageBuildOptions { Platform = "android" });
            Assert.True(
                androidCheck.Succeeded,
                string.Join("; ", androidCheck.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(
                ["android-mod", "entry"],
                androidCheck.Packages.Select(package => package.Name).OrderBy(name => name, StringComparer.Ordinal).ToArray());

            PackageBuildPlan androidPlan = await PackageBuildService.PlanAsync(
                root,
                new PackageBuildOptions { Platform = "android" });
            Assert.True(androidPlan.Succeeded);
            Assert.Equal(["android-mod", "entry"], androidPlan.OrderedNames.ToArray());

            PackageBuildOptions androidOptions = new()
            {
                Platform = "android",
                EnableCache = true,
                MaxParallelism = 2,
            };
            PackageBuildReport report = await PackageBuildService.BuildAsync(root, androidOptions);
            Assert.True(
                report.Succeeded,
                string.Join("\n", report.Diagnostics.Select(diagnostic => $"{diagnostic.Code}: {diagnostic.Message}")));
            Assert.Equal(["android-mod", "entry"], report.Results.Select(result => result.Manifest.Name).ToArray());
            Assert.DoesNotContain(report.Results, result => result.Manifest.Name == "win-mod");

            PackageArtifact moduleManifest = Assert.Single(
                report.ByPackage["entry"].Artifacts,
                artifact => artifact.RelativePath.EndsWith("module-manifest.json", StringComparison.OrdinalIgnoreCase));
            using JsonDocument summary = JsonDocument.Parse(File.ReadAllText(moduleManifest.FullPath));
            JsonElement module = Assert.Single(summary.RootElement.GetProperty("modules").EnumerateArray());
            Assert.Equal("demo.android", module.GetProperty("id").GetString());
            Assert.Equal("android_mod", module.GetProperty("crate").GetString());
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public void ModulePlatformValidationRejectsIncompatibleDependencies()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "PlatformValidation"
                [packages]
                include = ["packages"]
                """);
            WriteRustModule(root, "win-mod", "demo.win", "platforms = [\"windows\"]", "win_mod");
            Write(root, "packages/consumer/Cargo.toml", """
                [package]
                name = "consumer"
                version = "0.1.0"
                edition = "2021"
                """);
            Write(root, "packages/consumer/src/lib.rs", "pub fn consumer() {}");
            Write(root, "packages/consumer/resonate.package.toml", """
                schema = 1
                [package]
                name = "consumer"
                dependencies = ["win-mod"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                [build.cache]
                inputs = ["src/**", "Cargo.toml"]
                """);

            PackageCheckResult windowsCheck = PackageBuildService.Check(
                root,
                new PackageBuildOptions { Platform = "windows" });
            Assert.True(windowsCheck.Succeeded);
            Assert.Equal(
                ["consumer", "win-mod"],
                windowsCheck.Packages.Select(package => package.Name).OrderBy(name => name, StringComparer.Ordinal).ToArray());

            BuilderException incompatible = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root, new PackageBuildOptions { Platform = "android" }));
            Assert.Equal("module.unsupported-platform-dependency", incompatible.Code);
            Assert.Contains("win-mod", incompatible.Message, StringComparison.Ordinal);
            Assert.Contains("android", incompatible.Message, StringComparison.Ordinal);

            Write(root, "packages/win-mod/resonate.package.toml", """
                schema = 1
                [package]
                name = "win-mod"
                dependencies = []
                [module]
                id = "demo.win"
                version = "1.0.0"
                platforms = ["plan9"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException unknownPlatform = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", unknownPlatform.Code);

            Write(root, "packages/win-mod/resonate.package.toml", """
                schema = 1
                [package]
                name = "win-mod"
                dependencies = []
                [module]
                id = "demo.win"
                version = "1.0.0"
                platforms = ["windows", "WINDOWS"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException duplicatePlatform = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.duplicate-value", duplicatePlatform.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ModuleArchitecturesFilterSelectionAndRejectIncompatibleDependencies()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "ArchitectureDemo"
                [packages]
                include = ["packages"]
                """);
            WriteRustModule(root, "x64-mod", "demo.x64", "architectures = [\"x86_64\"]", "x64_mod");
            WriteRustModule(root, "arm-mod", "demo.arm", "architectures = [\"aarch64\"]", "arm_mod");
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "architecture_game"
                """);

            PackageCheckResult x64Check = PackageBuildService.Check(
                root,
                new PackageBuildOptions { Platform = "windows", Architecture = "amd64" });
            Assert.True(
                x64Check.Succeeded,
                string.Join("; ", x64Check.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(
                ["entry", "x64-mod"],
                x64Check.Packages.Select(package => package.Name).OrderBy(name => name, StringComparer.Ordinal).ToArray());

            PackageCheckResult armCheck = PackageBuildService.Check(
                root,
                new PackageBuildOptions { Platform = "windows", Architecture = "arm64" });
            Assert.True(
                armCheck.Succeeded,
                string.Join("; ", armCheck.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(
                ["arm-mod", "entry"],
                armCheck.Packages.Select(package => package.Name).OrderBy(name => name, StringComparer.Ordinal).ToArray());

            PackageBuildPlan armPlan = await PackageBuildService.PlanAsync(
                root,
                new PackageBuildOptions { Platform = "windows", Architecture = "aarch64" });
            Assert.True(armPlan.Succeeded);
            Assert.Equal(["arm-mod", "entry"], armPlan.OrderedNames.ToArray());

            Write(root, "packages/consumer/Cargo.toml", """
                [package]
                name = "consumer"
                version = "0.1.0"
                edition = "2021"
                """);
            Write(root, "packages/consumer/src/lib.rs", "pub fn consumer() {}");
            Write(root, "packages/consumer/resonate.package.toml", """
                schema = 1
                [package]
                name = "consumer"
                dependencies = ["x64-mod"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                [build.cache]
                inputs = ["src/**", "Cargo.toml"]
                """);
            BuilderException incompatible = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(
                    root,
                    new PackageBuildOptions { Platform = "windows", Architecture = "aarch64" }));
            Assert.Equal("module.unsupported-architecture-dependency", incompatible.Code);
            Assert.Contains("x64-mod", incompatible.Message, StringComparison.Ordinal);

            Write(root, "packages/x64-mod/resonate.package.toml", """
                schema = 1
                [package]
                name = "x64-mod"
                dependencies = []
                [module]
                id = "demo.x64"
                version = "1.0.0"
                architectures = ["mips"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException unknownArchitecture = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", unknownArchitecture.Code);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CliCheckAcceptsPlatformAndArchitectureOptions()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "CliTargetDemo"
                [packages]
                include = ["packages"]
                """);
            WriteRustModule(
                root,
                "android-mod",
                "demo.android",
                "platforms = [\"android\"]\narchitectures = [\"aarch64\"]",
                "android_mod");
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "cli_target_game"
                """);

            using (StringWriter stdout = new())
            using (StringWriter stderr = new())
            {
                int code = await BuilderCli.RunAsync(
                    [
                        "check",
                        "--project",
                        root,
                        "--platform",
                        "android",
                        "--architecture",
                        "arm64",
                        "--json",
                    ],
                    stdout,
                    stderr);
                Assert.Equal(0, code);
                Assert.Equal(string.Empty, stderr.ToString());
                using JsonDocument document = JsonDocument.Parse(stdout.ToString());
                string[] packages = document.RootElement
                    .GetProperty("packages")
                    .EnumerateArray()
                    .Select(package => package.GetProperty("name").GetString()!)
                    .OrderBy(name => name, StringComparer.Ordinal)
                    .ToArray();
                Assert.Equal(["android-mod", "entry"], packages);
            }

            using (StringWriter stdout = new())
            using (StringWriter stderr = new())
            {
                int code = await BuilderCli.RunAsync(
                    ["check", "--project", root, "--platform", "windows", "--json"],
                    stdout,
                    stderr);
                Assert.Equal(0, code);
                using JsonDocument document = JsonDocument.Parse(stdout.ToString());
                string[] packages = document.RootElement
                    .GetProperty("packages")
                    .EnumerateArray()
                    .Select(package => package.GetProperty("name").GetString()!)
                    .ToArray();
                Assert.Equal(["entry"], packages);
            }
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
