using Xunit;

namespace Resonate.Builder.Tests;

public class ModuleDependencyManifestTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-moduledep-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static string ModuleManifest(
        string packageName,
        string moduleId,
        string version,
        string dependencyTables = "",
        string? extraRoot = null)
    {
        return $"""
            schema = 1
            [package]
            name = "{packageName}"
            dependencies = []
            [module]
            id = "{moduleId}"
            version = "{version}"
            registration = "register"
            {dependencyTables}
            {extraRoot ?? string.Empty}
            [build]
            tool = "builder"
            task = "rust"
            [build.rust]
            manifest = "Cargo.toml"
            """;
    }

    private static void WriteProject(string root, string modulesSection = "")
    {
        Write(root, "resonate.toml", $"""
            schema = 1
            [project]
            name = "ModuleDependencyDemo"
            [packages]
            include = ["packages"]
            {modulesSection}
            """);
    }

    [Fact]
    public void ModuleDependenciesValidateVersionsSelectionAndCycles()
    {
        string root = CreateTempDirectory();
        try
        {
            WriteProject(root);
            Write(root, "packages/core-mod/Cargo.toml", """
                [package]
                name = "core-mod"
                version = "0.1.0"
                edition = "2021"
                """);
            Write(root, "packages/core-mod/src/lib.rs", "pub fn register() {}");
            Write(
                root,
                "packages/core-mod/resonate.package.toml",
                ModuleManifest("core-mod", "demo.core", "1.2.0"));

            Write(root, "packages/render-mod/Cargo.toml", """
                [package]
                name = "render-mod"
                version = "0.1.0"
                edition = "2021"
                """);
            Write(root, "packages/render-mod/src/lib.rs", "pub fn register() {}");
            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.core" = ">=1.0.0"
                    """));

            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "module_dep_game"
                """);

            PackageCheckResult check = PackageBuildService.Check(
                root,
                new PackageBuildOptions { Platform = "windows" });
            Assert.True(
                check.Succeeded,
                string.Join("; ", check.Diagnostics.Select(diagnostic => diagnostic.Message)));
            Assert.Equal(
                ["core-mod", "entry", "render-mod"],
                check.Packages.Select(package => package.Name).OrderBy(name => name, StringComparer.Ordinal).ToArray());
            PackageManifest renderPackage = Assert.Single(
                check.Packages,
                package => package.Name == "render-mod");
            Assert.Contains("core-mod", renderPackage.Dependencies);

            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.core" = ">=2.0.0"
                    """));
            BuilderException versionMismatch = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.version-mismatch", versionMismatch.Code);

            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.missing" = "*"
                    """));
            BuilderException missing = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.dependency-missing", missing.Code);

            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.optional_dependencies]
                    "demo.missing" = "*"
                    """));
            Assert.True(PackageBuildService.Check(root).Succeeded);

            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.core" = ">=1.0.0"
                    """));
            WriteProject(root, """
                [modules]
                enabled = ["demo.render"]
                """);
            BuilderException disabled = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.disabled-dependency", disabled.Code);

            WriteProject(root);
            Write(root, "packages/audio-mod/Cargo.toml", """
                [package]
                name = "audio-mod"
                version = "0.1.0"
                edition = "2021"
                """);
            Write(root, "packages/audio-mod/src/lib.rs", "pub fn register() {}");
            Write(
                root,
                "packages/audio-mod/resonate.package.toml",
                ModuleManifest(
                    "audio-mod",
                    "demo.audio",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.render" = "==1.0.0"
                    """));
            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.core" = ">=1.0.0"
                    "demo.audio" = "*"
                    """));
            BuilderException cycle = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.dependency-cycle", cycle.Code);
            Assert.Contains("demo.render", cycle.Message, StringComparison.Ordinal);

            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0.0",
                    """
                    [module.dependencies]
                    "demo.core" = "not-a-version"
                    """));
            BuilderException invalidRequirement = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", invalidRequirement.Code);

            Write(
                root,
                "packages/render-mod/resonate.package.toml",
                ModuleManifest(
                    "render-mod",
                    "demo.render",
                    "1.0",
                    """
                    [module.dependencies]
                    "demo.core" = "*"
                    """));
            BuilderException invalidVersion = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", invalidVersion.Code);
        }
        finally
        {
            try
            {
                Directory.Delete(root, recursive: true);
            }
            catch (IOException)
            {
            }
        }
    }
}
