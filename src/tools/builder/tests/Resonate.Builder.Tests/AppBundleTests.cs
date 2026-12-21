using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class AppBundleTests
{
    private sealed class BundleFixture : IDisposable
    {
        public string Root { get; }
        public string RuntimePack { get; }
        public string ManagedApp { get; }
        public string Content { get; }
        public string Destination { get; }

        public BundleFixture()
        {
            Root = Path.Combine(Path.GetTempPath(), $"resonate-bundle-{Guid.NewGuid():N}");
            RuntimePack = Path.Combine(Root, "runtime-pack");
            ManagedApp = Path.Combine(Root, "managed");
            Content = Path.Combine(Root, "content");
            Destination = Path.Combine(Root, "app");
            string native = Path.Combine(RuntimePack, "runtimes", "win-x64", "native");
            string managedRuntime = Path.Combine(RuntimePack, "runtimes", "win-x64", "lib", "net11.0");
            Directory.CreateDirectory(native);
            Directory.CreateDirectory(managedRuntime);
            File.WriteAllText(Path.Combine(native, "hostfxr.dll"), "hostfxr");
            File.WriteAllText(Path.Combine(native, "hostpolicy.dll"), "hostpolicy");
            File.WriteAllText(Path.Combine(native, "coreclr.dll"), "coreclr");
            File.WriteAllText(Path.Combine(native, "clrjit.dll"), "clrjit");
            File.WriteAllText(Path.Combine(managedRuntime, "System.Runtime.dll"), "system-runtime");
            Directory.CreateDirectory(ManagedApp);
            File.WriteAllText(Path.Combine(ManagedApp, "Game.dll"), "game");
            File.WriteAllText(Path.Combine(ManagedApp, "Game.runtimeconfig.json"), "{}");
            File.WriteAllText(Path.Combine(ManagedApp, "Game.deps.json"), "{}");
            Directory.CreateDirectory(Path.Combine(ManagedApp, "plugins"));
            File.WriteAllText(Path.Combine(ManagedApp, "plugins", "plugin.dll"), "plugin");
            Directory.CreateDirectory(Content);
            File.WriteAllText(Path.Combine(Content, "level.bin"), "level");
            Directory.CreateDirectory(Path.Combine(Content, "textures"));
            File.WriteAllText(Path.Combine(Content, "textures", "hero.bin"), "texture");
        }

        public AppBundleOptions Options(bool overwrite = true) => new()
        {
            RuntimePackRoot = RuntimePack,
            Rid = "win-x64",
            Tfm = "net11.0",
            ManagedAppDirectory = ManagedApp,
            DestinationDirectory = Destination,
            EntryAssembly = "Game.dll",
            ContentDirectory = Content,
            Overwrite = overwrite,
        };

        public void Dispose()
        {
            if (Directory.Exists(Root))
            {
                Directory.Delete(Root, recursive: true);
            }
        }
    }

    [Fact]
    public void StageBuildsDeterministicBundleAndManifest()
    {
        using BundleFixture fixture = new();
        AppBundleManifest manifest = AppBundleStager.Stage(fixture.Options());
        Assert.Equal(1, manifest.FormatVersion);
        Assert.Equal("win-x64", manifest.Rid);
        Assert.Equal("net11.0", manifest.Tfm);
        Assert.Equal("Game.dll", manifest.EntryAssembly);
        Assert.Equal("Game.runtimeconfig.json", manifest.RuntimeConfig);

        string[] paths = manifest.Files.Select(file => file.Path).ToArray();
        Assert.Equal(paths.OrderBy(path => path, StringComparer.Ordinal), paths);
        Assert.Contains("hostfxr.dll", paths);
        Assert.Contains("hostpolicy.dll", paths);
        Assert.Contains("coreclr.dll", paths);
        Assert.Contains("System.Runtime.dll", paths);
        Assert.Contains("Game.dll", paths);
        Assert.Contains("Game.runtimeconfig.json", paths);
        Assert.Contains("plugins/plugin.dll", paths);
        Assert.Contains("Content/level.bin", paths);
        Assert.Contains("Content/textures/hero.bin", paths);
        Assert.DoesNotContain(AppBundleStager.ManifestFileName, paths);

        RuntimePackStager.ValidateBundledRuntime(fixture.Destination, "win-x64");
        Assert.Equal("level", File.ReadAllText(Path.Combine(fixture.Destination, "Content", "level.bin")));
        Assert.Equal("plugin", File.ReadAllText(Path.Combine(fixture.Destination, "plugins", "plugin.dll")));
        BundleFile game = manifest.Files.Single(file => file.Path == "Game.dll");
        Assert.Equal(4, game.Size);
        Assert.Matches("^[0-9a-f]{64}$", game.Sha256);

        string manifestPath = Path.Combine(fixture.Destination, AppBundleStager.ManifestFileName);
        using JsonDocument document = JsonDocument.Parse(File.ReadAllText(manifestPath));
        Assert.Equal("Game.dll", document.RootElement.GetProperty("entryAssembly").GetString());
        Assert.Equal("win-x64", document.RootElement.GetProperty("rid").GetString());
        Assert.Equal(manifest.Files.Count, document.RootElement.GetProperty("files").GetArrayLength());
    }

    [Fact]
    public void StageRejectsNonEmptyDestinationWhenOverwriteDisabled()
    {
        using BundleFixture fixture = new();
        AppBundleStager.Stage(fixture.Options());
        BuilderException error = Assert.Throws<BuilderException>(
            () => AppBundleStager.Stage(fixture.Options(overwrite: false)));
        Assert.Equal("bundle.destination-not-empty", error.Code);
    }

    [Fact]
    public void StageValidatesEntryAssemblyAndRuntimeConfig()
    {
        using BundleFixture fixture = new();
        AppBundleOptions missingEntry = fixture.Options() with { EntryAssembly = "Missing.dll" };
        BuilderException entryError = Assert.Throws<BuilderException>(() => AppBundleStager.Stage(missingEntry));
        Assert.Equal("bundle.entry-missing", entryError.Code);

        AppBundleOptions missingContent = fixture.Options() with
        {
            ContentDirectory = Path.Combine(fixture.Root, "missing-content"),
        };
        BuilderException contentError = Assert.Throws<BuilderException>(() => AppBundleStager.Stage(missingContent));
        Assert.Equal("bundle.content-dir-missing", contentError.Code);

        File.Delete(Path.Combine(fixture.ManagedApp, "Game.runtimeconfig.json"));
        BuilderException configError = Assert.Throws<BuilderException>(() => AppBundleStager.Stage(fixture.Options()));
        Assert.Equal("bundle.runtimeconfig-missing", configError.Code);
    }

    [Fact]
    public void VerifyAcceptsStagedBundleAndRejectsTampering()
    {
        using BundleFixture fixture = new();
        AppBundleManifest staged = AppBundleStager.Stage(fixture.Options());
        AppBundleManifest read = AppBundleVerifier.ReadManifest(fixture.Destination);
        Assert.Equal(staged.Files.Count, read.Files.Count);
        AppBundleVerification verification = AppBundleVerifier.Verify(fixture.Destination);
        Assert.Equal(staged.Files.Count, verification.FileCount);
        Assert.Equal(staged.Files.Sum(file => file.Size), verification.TotalBytes);

        File.WriteAllText(Path.Combine(fixture.Destination, "Game.dll"), "EVIL");
        BuilderException hashError = Assert.Throws<BuilderException>(
            () => AppBundleVerifier.Verify(fixture.Destination));
        Assert.Equal("bundle.file-hash-mismatch", hashError.Code);

        AppBundleStager.Stage(fixture.Options());
        File.WriteAllText(Path.Combine(fixture.Destination, "extra.bin"), "extra");
        BuilderException extraError = Assert.Throws<BuilderException>(
            () => AppBundleVerifier.Verify(fixture.Destination));
        Assert.Equal("bundle.unexpected-file", extraError.Code);

        File.Delete(Path.Combine(fixture.Destination, "extra.bin"));
        File.Delete(Path.Combine(fixture.Destination, "coreclr.dll"));
        BuilderException missingRuntime = Assert.Throws<BuilderException>(
            () => AppBundleVerifier.Verify(fixture.Destination));
        Assert.Equal("runtime.bundle-incomplete", missingRuntime.Code);

        File.WriteAllText(Path.Combine(fixture.Destination, "coreclr.dll"), "coreclr");
        File.Delete(Path.Combine(fixture.Destination, AppBundleStager.ManifestFileName));
        BuilderException missingManifest = Assert.Throws<BuilderException>(
            () => AppBundleVerifier.Verify(fixture.Destination));
        Assert.Equal("bundle.manifest-missing", missingManifest.Code);
    }

    [Fact]
    public void VerifyRejectsMalformedOrUnsafeManifestEntries()
    {
        using BundleFixture fixture = new();
        AppBundleStager.Stage(fixture.Options());
        string manifestPath = Path.Combine(fixture.Destination, AppBundleStager.ManifestFileName);
        File.WriteAllText(manifestPath, "{not-json");
        BuilderException invalidJson = Assert.Throws<BuilderException>(
            () => AppBundleVerifier.Verify(fixture.Destination));
        Assert.Equal("bundle.manifest-invalid", invalidJson.Code);

        AppBundleStager.Stage(fixture.Options());
        string valid = File.ReadAllText(manifestPath);
        string unsafePath = valid.Replace("\"Game.dll\"", "\"../Game.dll\"", StringComparison.Ordinal);
        Assert.NotEqual(valid, unsafePath);
        File.WriteAllText(manifestPath, unsafePath);
        BuilderException invalidPath = Assert.Throws<BuilderException>(
            () => AppBundleVerifier.Verify(fixture.Destination));
        Assert.Equal("bundle.manifest-invalid", invalidPath.Code);
    }

    [Fact]
    public async Task AppBundlePassStagesThroughPipelineAndPublishesManifest()
    {
        using BundleFixture fixture = new();
        Blackboard board = new();
        board.SetGlobal(AppBundlePass.RuntimePackRootKey, fixture.RuntimePack);
        board.SetGlobal(AppBundlePass.RidKey, "win-x64");
        board.SetGlobal(AppBundlePass.TfmKey, "net11.0");
        board.SetGlobal(AppBundlePass.ManagedAppDirectoryKey, fixture.ManagedApp);
        board.SetGlobal(AppBundlePass.DestinationDirectoryKey, fixture.Destination);
        board.SetGlobal(AppBundlePass.EntryAssemblyKey, "Game.dll");
        board.SetGlobal(AppBundlePass.ContentDirectoryKey, fixture.Content);
        board.SetGlobal(AppBundlePass.OverwriteKey, true);

        Pipeline pipeline = Pipeline.Create("bundle", [new AppBundlePass()]);
        PipelineReport report = await pipeline.ExecuteAsync(board);
        Assert.True(report.Succeeded, string.Join("; ", report.Diagnostics));
        Assert.Single(report.Results);
        Assert.Equal(PassStatus.Succeeded, report.Results[0].Status);

        Assert.True(board.TryGetGlobal<AppBundleManifest>(AppBundlePass.ManifestKey, out AppBundleManifest? manifest));
        Assert.NotNull(manifest);
        Assert.True(board.TryGetGlobal<int>(AppBundlePass.FileCountKey, out int fileCount));
        Assert.Equal(manifest.Files.Count, fileCount);
        Assert.True(board.TryGetGlobal<long>(AppBundlePass.TotalBytesKey, out long totalBytes));
        Assert.Equal(manifest.Files.Sum(file => file.Size), totalBytes);
        AppBundleVerification verification = AppBundleVerifier.Verify(fixture.Destination);
        Assert.Equal(manifest.Files.Count, verification.FileCount);
    }
}
