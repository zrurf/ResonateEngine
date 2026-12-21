using System.Runtime.InteropServices;
using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class RustPackageBuildTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-rust-{Guid.NewGuid():N}");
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
    public async Task RustPackagesCompileRlibsAndCacheBySourceAndToolchain()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "RustDemo"
                [packages]
                include = ["packages"]
                """);
            Write(root, "packages/rust-lib/Cargo.toml", """
                [package]
                name = "rust_lib"
                version = "0.1.0"
                edition = "2021"

                [lib]
                path = "src/lib.rs"
                """);
            Write(root, "packages/rust-lib/src/lib.rs", """
                pub fn answer() -> u32 {
                    42
                }
                """);
            Write(root, "packages/rust-lib/resonate.package.toml", """
                schema = 1
                [package]
                name = "rust-lib"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                [build.cache]
                inputs = ["src/**", "Cargo.toml"]
                """);

            PackageBuildOptions options = new()
            {
                EnableCache = true,
                MaxParallelism = 2,
            };
            PackageBuildPlan plan = await PackageBuildService.PlanAsync(root, options);
            Assert.DoesNotContain(plan.Diagnostics, diagnostic => diagnostic.Severity == DiagnosticSeverity.Error);
            PackagePlanEntry entry = Assert.Single(plan.Entries);
            Assert.Equal("rust", entry.Task);
            Assert.Equal(PackagePlanCacheStatus.Miss, entry.Cache.Status);
            Assert.NotNull(entry.Cache.Key);

            PackageBuildReport report = await PackageBuildService.BuildAsync(root, options);
            Assert.True(
                report.Succeeded,
                string.Join("\n", report.Diagnostics.Select(diagnostic => $"{diagnostic.Code}: {diagnostic.Message}")));
            PackageBuildResult result = Assert.Single(report.Results);
            PackageArtifact artifact = Assert.Single(result.Artifacts);
            Assert.EndsWith(".rlib", artifact.RelativePath, StringComparison.OrdinalIgnoreCase);
            Assert.StartsWith(".build/gen/rust/rust_lib/", artifact.RelativePath, StringComparison.Ordinal);
            Assert.True(File.Exists(artifact.FullPath));
            Assert.True(new FileInfo(artifact.FullPath).Length > 0);
            Assert.False(result.CacheHit);

            PackageBuildPlan cachedPlan = await PackageBuildService.PlanAsync(root, options);
            Assert.Equal(PackagePlanCacheStatus.Hit, Assert.Single(cachedPlan.Entries).Cache.Status);

            PackageBuildReport cached = await PackageBuildService.BuildAsync(root, options);
            Assert.True(cached.Succeeded, string.Join("\n", cached.Diagnostics));
            Assert.True(Assert.Single(cached.Results).CacheHit);

            Write(root, "packages/rust-lib/src/lib.rs", """
                pub fn answer() -> u32 {
                    43
                }
                """);
            PackageBuildReport rebuilt = await PackageBuildService.BuildAsync(root, options);
            Assert.True(rebuilt.Succeeded, string.Join("\n", rebuilt.Diagnostics));
            PackageBuildResult rebuiltResult = Assert.Single(rebuilt.Results);
            Assert.False(rebuiltResult.CacheHit);
            Assert.Equal("rust", rebuiltResult.Manifest.Build!.Task);
            PackageArtifact rebuiltArtifact = Assert.Single(rebuiltResult.Artifacts);
            Assert.EndsWith(".rlib", rebuiltArtifact.RelativePath, StringComparison.OrdinalIgnoreCase);
            Assert.True(File.Exists(rebuiltArtifact.FullPath));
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

    [Fact]
    public void ManifestRequiresRustTableForRustTask()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", "schema = 1\n[project]\nname = \"Demo\"\n");
            Write(root, "packages/r/resonate.package.toml", """
                schema = 1
                [package]
                name = "r"
                [build]
                tool = "builder"
                task = "rust"
                """);
            BuilderException exception = Assert.Throws<BuilderException>(() => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.missing-key", exception.Code);

            Write(root, "packages/r/resonate.package.toml", """
                schema = 1
                [package]
                name = "r"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "src/lib.rs"
                """);
            BuilderException invalid = Assert.Throws<BuilderException>(() => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", invalid.Code);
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

    [Fact]
    public async Task RustEntryLinksEnabledModulesIntoNativeLibraryAndCaches()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "RustEntryDemo"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.a"]
                """);
            if (OperatingSystem.IsWindows())
            {
                Write(root, ".cargo/config.toml", """
                    [target.x86_64-pc-windows-msvc]
                    linker = "rust-lld"
                    """);
            }
            Write(root, "packages/mod-a/Cargo.toml", """
                [package]
                name = "mod-a"
                version = "0.1.0"
                edition = "2021"

                [lib]
                name = "mod_a"
                path = "src/lib.rs"
                """);
            Write(root, "packages/mod-a/src/lib.rs", """
                pub fn register() {}
                #[no_mangle]
                pub extern "C" fn module_a_marker() -> u32 { 1 }
                """);
            Write(root, "packages/mod-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-a"
                dependencies = []
                [module]
                id = "demo.a"
                version = "1.0.0"
                registration = "register"
                [module.contributions]
                services = ["mod.a.service"]
                extension_points = ["render.effects"]
                extension_contributions = ["render.effects:bloom"]
                uri_schemes = ["mod"]
                cvars = ["mod.a.flag"]
                console_commands = ["mod.a.status"]
                settings = ["mod.a.value"]
                capabilities = ["platform.hdr"]
                [module.optional_dependencies]
                "demo.b" = "*"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                [build.cache]
                inputs = ["src/**", "Cargo.toml"]
                """);
            Write(root, "packages/mod-b/Cargo.toml", """
                [package]
                name = "mod-b"
                version = "0.1.0"
                edition = "2021"
                """);
            Write(root, "packages/mod-b/src/lib.rs", "this source is intentionally invalid and must not compile");
            Write(root, "packages/mod-b/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-b"
                dependencies = []
                [module]
                id = "demo.b"
                version = "1.0.0"
                registration = "register"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            Write(root, "packages/game-entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "game-entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "demo_game"
                crate_type = "cdylib"
                [build.cache]
                inputs = ["resonate.package.toml"]
                """);

            PackageBuildOptions options = new()
            {
                EnableCache = true,
                MaxParallelism = 2,
            };
            PackageBuildReport report = await PackageBuildService.BuildAsync(root, options);
            Assert.True(
                report.Succeeded,
                string.Join("\n", report.Diagnostics.Select(diagnostic => $"{diagnostic.Code}: {diagnostic.Message}")));
            Assert.Equal(["mod-a", "game-entry"], report.Results.Select(result => result.Manifest.Name).ToArray());
            Assert.DoesNotContain(report.Results, result => result.Manifest.Name == "mod-b");

            IReadOnlyList<PackageArtifact> entryArtifacts = report.ByPackage["game-entry"].Artifacts;
            PackageArtifact manifestArtifact = Assert.Single(
                entryArtifacts,
                entry => entry.RelativePath.EndsWith("module-manifest.json", StringComparison.OrdinalIgnoreCase));
            PackageArtifact artifact = Assert.Single(
                entryArtifacts,
                entry => !entry.RelativePath.EndsWith("module-manifest.json", StringComparison.OrdinalIgnoreCase));
            string expectedExtension = OperatingSystem.IsWindows()
                ? ".dll"
                : OperatingSystem.IsMacOS()
                    ? ".dylib"
                    : ".so";
            Assert.EndsWith(expectedExtension, artifact.RelativePath, StringComparison.OrdinalIgnoreCase);
            Assert.StartsWith(".build/gen/rust/game-entry/", artifact.RelativePath, StringComparison.Ordinal);
            Assert.True(File.Exists(artifact.FullPath));
            Assert.True(new FileInfo(artifact.FullPath).Length > 0);

            using (JsonDocument summary = JsonDocument.Parse(File.ReadAllText(manifestArtifact.FullPath)))
            {
                JsonElement jsonRoot = summary.RootElement;
                Assert.Equal(1, jsonRoot.GetProperty("schema").GetInt32());
                JsonElement entry = jsonRoot.GetProperty("entry");
                Assert.Equal("rust-entry", entry.GetProperty("kind").GetString());
                Assert.Equal("game-entry", entry.GetProperty("package").GetString());
                Assert.Equal("demo_game", entry.GetProperty("name").GetString());
                Assert.Equal(artifact.RelativePath, entry.GetProperty("artifact").GetString());
                Assert.Equal("cdylib", entry.GetProperty("crate_type").GetString());
                JsonElement module = Assert.Single(jsonRoot.GetProperty("modules").EnumerateArray());
                Assert.Equal("demo.a", module.GetProperty("id").GetString());
                Assert.Equal("1.0.0", module.GetProperty("version").GetString());
                Assert.Equal("mod-a", module.GetProperty("package").GetString());
                Assert.Equal("rust", module.GetProperty("language").GetString());
                Assert.Equal("mod-a", module.GetProperty("cargo_package").GetString());
                Assert.Equal("mod_a", module.GetProperty("crate").GetString());
                Assert.Equal("register", module.GetProperty("registration").GetString());
                JsonElement contributions = module.GetProperty("contributions");
                Assert.Equal(
                    "mod.a.service",
                    Assert.Single(contributions.GetProperty("services").EnumerateArray()).GetString());
                Assert.Equal(
                    "render.effects",
                    Assert.Single(contributions.GetProperty("extension_points").EnumerateArray()).GetString());
                Assert.Equal(
                    "render.effects:bloom",
                    Assert.Single(contributions.GetProperty("extension_contributions").EnumerateArray()).GetString());
                Assert.Equal(
                    "mod",
                    Assert.Single(contributions.GetProperty("uri_schemes").EnumerateArray()).GetString());
                Assert.Equal(
                    "mod.a.flag",
                    Assert.Single(contributions.GetProperty("cvars").EnumerateArray()).GetString());
                Assert.Equal(
                    "mod.a.status",
                    Assert.Single(contributions.GetProperty("console_commands").EnumerateArray()).GetString());
                Assert.Equal(
                    "mod.a.value",
                    Assert.Single(contributions.GetProperty("settings").EnumerateArray()).GetString());
                Assert.Equal(
                    "platform.hdr",
                    Assert.Single(contributions.GetProperty("capabilities").EnumerateArray()).GetString());
                JsonElement dependency = Assert.Single(module.GetProperty("dependencies").EnumerateArray());
                Assert.Equal("demo.b", dependency.GetProperty("id").GetString());
                Assert.Equal("*", dependency.GetProperty("version").GetString());
                Assert.True(dependency.GetProperty("optional").GetBoolean());
            }

            Assert.True(NativeLibrary.TryLoad(artifact.FullPath, out IntPtr library));
            try
            {
                Assert.True(NativeLibrary.TryGetExport(library, "resonate_module_count", out _));
                Assert.True(NativeLibrary.TryGetExport(library, "resonate_module_manifest_ptr", out _));
                Assert.True(NativeLibrary.TryGetExport(library, "resonate_module_manifest_len", out _));
            }
            finally
            {
                NativeLibrary.Free(library);
            }

            string generatedCrate = Path.Combine(
                root,
                "packages",
                "game-entry",
                ".build",
                "gen",
                "rust",
                "game-entry",
                "crate");
            string generatedManifest = File.ReadAllText(Path.Combine(generatedCrate, "Cargo.toml"));
            Assert.Contains("crate-type = [\"cdylib\"]", generatedManifest, StringComparison.Ordinal);
            Assert.Contains("mod_a = { path =", generatedManifest, StringComparison.Ordinal);
            Assert.Contains("package = \"mod-a\"", generatedManifest, StringComparison.Ordinal);
            Assert.DoesNotContain("mod_b", generatedManifest, StringComparison.Ordinal);
            string generatedSource = File.ReadAllText(Path.Combine(generatedCrate, "src", "lib.rs"));
            Assert.Contains("include_str!(\"module-manifest.json\")", generatedSource, StringComparison.Ordinal);
            Assert.Contains("extern crate mod_a;", generatedSource, StringComparison.Ordinal);
            Assert.Contains("(\"demo.a\", \"1.0.0\", \"mod_a\")", generatedSource, StringComparison.Ordinal);
            Assert.Contains("mod_a::register();", generatedSource, StringComparison.Ordinal);
            Assert.DoesNotContain("mod_b", generatedSource, StringComparison.Ordinal);
            string embeddedManifestPath = Path.Combine(generatedCrate, "src", "module-manifest.json");
            Assert.Equal(
                File.ReadAllText(manifestArtifact.FullPath),
                File.ReadAllText(embeddedManifestPath));

            PackageBuildReport cached = await PackageBuildService.BuildAsync(root, options);
            Assert.True(cached.Succeeded, string.Join("\n", cached.Diagnostics));
            Assert.All(cached.Results, result => Assert.True(result.CacheHit));

            Write(root, "packages/mod-a/src/lib.rs", """
                pub fn register() {}
                #[no_mangle]
                pub extern "C" fn module_a_marker() -> u32 { 2 }
                """);
            PackageBuildReport rebuilt = await PackageBuildService.BuildAsync(root, options);
            Assert.True(rebuilt.Succeeded, string.Join("\n", rebuilt.Diagnostics));
            Assert.False(rebuilt.ByPackage["mod-a"].CacheHit);
            Assert.False(rebuilt.ByPackage["game-entry"].CacheHit);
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

    [Fact]
    public async Task RustEntryLinksModuleSelectedFromVirtualCargoWorkspace()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "RustWorkspaceEntryDemo"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.ws"]
                """);
            if (OperatingSystem.IsWindows())
            {
                Write(root, ".cargo/config.toml", """
                    [target.x86_64-pc-windows-msvc]
                    linker = "rust-lld"
                    """);
            }
            Write(root, "packages/mod-ws/Cargo.toml", """
                [workspace]
                members = ["crates/mod-ws"]
                resolver = "2"
                """);
            Write(root, "packages/mod-ws/crates/mod-ws/Cargo.toml", """
                [package]
                name = "mod-ws"
                version = "0.1.0"
                edition = "2021"

                [lib]
                name = "mod_ws"
                path = "src/lib.rs"
                """);
            Write(root, "packages/mod-ws/crates/mod-ws/src/lib.rs", """
                pub fn register() {}
                #[no_mangle]
                pub extern "C" fn mod_ws_marker() -> u32 { 7 }
                """);
            Write(root, "packages/mod-ws/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-ws"
                dependencies = []
                [module]
                id = "demo.ws"
                version = "1.0.0"
                registration = "register"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                package = "mod-ws"
                [build.cache]
                inputs = ["crates/**", "Cargo.toml"]
                """);
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "ws_game"
                crate_type = "cdylib"
                [build.cache]
                inputs = ["resonate.package.toml"]
                """);

            PackageBuildReport report = await PackageBuildService.BuildAsync(
                root,
                new PackageBuildOptions { EnableCache = true, MaxParallelism = 2 });
            Assert.True(
                report.Succeeded,
                string.Join("\n", report.Diagnostics.Select(diagnostic => $"{diagnostic.Code}: {diagnostic.Message}")));
            Assert.Equal(["mod-ws", "entry"], report.Results.Select(result => result.Manifest.Name).ToArray());
            PackageArtifact artifact = Assert.Single(
                report.ByPackage["entry"].Artifacts,
                entry => !entry.RelativePath.EndsWith("module-manifest.json", StringComparison.OrdinalIgnoreCase));
            Assert.Single(
                report.ByPackage["entry"].Artifacts,
                entry => entry.RelativePath.EndsWith("module-manifest.json", StringComparison.OrdinalIgnoreCase));
            Assert.True(File.Exists(artifact.FullPath));
            string generatedCrate = Path.Combine(
                root,
                "packages",
                "entry",
                ".build",
                "gen",
                "rust",
                "entry",
                "crate");
            string generatedManifest = File.ReadAllText(Path.Combine(generatedCrate, "Cargo.toml"));
            Assert.Contains("mod_ws = { path =", generatedManifest, StringComparison.Ordinal);
            Assert.Contains("crates/mod-ws", generatedManifest, StringComparison.Ordinal);
            Assert.Contains("package = \"mod-ws\"", generatedManifest, StringComparison.Ordinal);
            string generatedSource = File.ReadAllText(Path.Combine(generatedCrate, "src", "lib.rs"));
            Assert.Contains("mod_ws::register();", generatedSource, StringComparison.Ordinal);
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

    [Fact]
    public void RustEntryManifestAndModuleSelectionAreValidated()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "RustEntryValidation"
                [packages]
                include = ["packages"]
                """);
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                [build]
                tool = "builder"
                task = "rust-entry"
                """);
            BuilderException missing = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.missing-key", missing.Code);

            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_type = "dll"
                """);
            BuilderException invalidKind = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", invalidKind.Code);

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "RustEntryValidation"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["ghost"]
                """);
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "demo_entry"
                """);
            Write(root, "packages/mod-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-a"
                [module]
                id = "demo.a"
                version = "1.0.0"
                registration = "register"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException unknown = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.unknown", unknown.Code);

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "RustEntryValidation"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.a"]
                """);
            Write(root, "packages/mod-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-a"
                [module]
                id = "demo.a"
                version = "1.0.0"
                registration = "not a path"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException invalidRegistration = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", invalidRegistration.Code);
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

    [Fact]
    public async Task ProjectModuleFeaturesPropagateToModuleAndEntryBuild()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "FeatureDemo"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.a"]
                [modules.features]
                "demo.a" = ["extra"]
                """);
            if (OperatingSystem.IsWindows())
            {
                Write(root, ".cargo/config.toml", """
                    [target.x86_64-pc-windows-msvc]
                    linker = "rust-lld"
                    """);
            }
            Write(root, "packages/mod-a/Cargo.toml", """
                [package]
                name = "mod-a"
                version = "0.1.0"
                edition = "2021"

                [lib]
                name = "mod_a"
                path = "src/lib.rs"

                [features]
                default = ["bad"]
                bad = []
                extra = []
                """);
            Write(root, "packages/mod-a/src/lib.rs", """
                pub fn register() {}

                #[cfg(feature = "bad")]
                compile_error!("default feature must be disabled");

                #[cfg(not(feature = "extra"))]
                compile_error!("extra feature must be enabled");
                """);
            Write(root, "packages/mod-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-a"
                dependencies = []
                [module]
                id = "demo.a"
                version = "1.0.0"
                registration = "register"
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                no_default_features = true
                [build.cache]
                inputs = ["src/**", "Cargo.toml"]
                """);
            Write(root, "packages/entry/resonate.package.toml", """
                schema = 1
                [package]
                name = "entry"
                dependencies = []
                [build]
                tool = "builder"
                task = "rust-entry"
                [build.rust_entry]
                crate_name = "feature_game"
                crate_type = "cdylib"
                [build.cache]
                inputs = ["resonate.package.toml"]
                """);

            PackageBuildReport report = await PackageBuildService.BuildAsync(
                root,
                new PackageBuildOptions { EnableCache = true, MaxParallelism = 2 });
            Assert.True(
                report.Succeeded,
                string.Join("\n", report.Diagnostics.Select(diagnostic => $"{diagnostic.Code}: {diagnostic.Message}")));
            Assert.Equal(["mod-a", "entry"], report.Results.Select(result => result.Manifest.Name).ToArray());
            string generatedCrate = Path.Combine(
                root,
                "packages",
                "entry",
                ".build",
                "gen",
                "rust",
                "entry",
                "crate");
            string generatedManifest = File.ReadAllText(Path.Combine(generatedCrate, "Cargo.toml"));
            Assert.Contains("default-features = false", generatedManifest, StringComparison.Ordinal);
            Assert.Contains("features = [\"extra\"]", generatedManifest, StringComparison.Ordinal);
            PackageArtifact moduleManifest = Assert.Single(
                report.ByPackage["entry"].Artifacts,
                artifact => artifact.RelativePath.EndsWith("module-manifest.json", StringComparison.OrdinalIgnoreCase));
            using (JsonDocument summary = JsonDocument.Parse(File.ReadAllText(moduleManifest.FullPath)))
            {
                JsonElement module = Assert.Single(
                    summary.RootElement.GetProperty("modules").EnumerateArray());
                Assert.Equal(
                    "extra",
                    Assert.Single(module.GetProperty("features").EnumerateArray()).GetString());
                Assert.True(module.GetProperty("no_default_features").GetBoolean());
            }

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "FeatureDemo"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.a"]
                [modules.features]
                "demo.unknown" = ["extra"]
                """);
            BuilderException unknown = Assert.Throws<BuilderException>(
                () => PackageBuildService.Check(root));
            Assert.Equal("module.unknown", unknown.Code);

            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "FeatureDemo"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.a"]
                [modules.features]
                "demo.a" = ["extra", "extra"]
                """);
            BuilderException duplicate = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.duplicate-value", duplicate.Code);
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

    [Fact]
    public void ModuleContributionManifestIsValidated()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "ContributionValidation"
                [packages]
                include = ["packages"]
                """);
            Write(root, "packages/mod-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-a"
                [module]
                id = "demo.a"
                version = "1.0.0"
                [module.contributions]
                extension_contributions = ["missing-colon"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException invalidContribution = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.invalid-value", invalidContribution.Code);

            Write(root, "packages/mod-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "mod-a"
                [module]
                id = "demo.a"
                version = "1.0.0"
                [module.contributions]
                services = ["mod.a.service", "mod.a.service"]
                [build]
                tool = "builder"
                task = "rust"
                [build.rust]
                manifest = "Cargo.toml"
                """);
            BuilderException duplicate = Assert.Throws<BuilderException>(
                () => ManifestLoader.LoadWorkspace(root));
            Assert.Equal("manifest.duplicate-value", duplicate.Code);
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
