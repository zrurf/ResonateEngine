using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class BundleCliTests
{
    private sealed class BundleFixture : IDisposable
    {
        public string Root { get; }
        public string Destination { get; }

        public BundleFixture()
        {
            Root = Path.Combine(Path.GetTempPath(), $"resonate-bundle-cli-{Guid.NewGuid():N}");
            string runtimePack = Path.Combine(Root, "runtime-pack");
            string managed = Path.Combine(Root, "managed");
            Destination = Path.Combine(Root, "app");
            string native = Path.Combine(runtimePack, "runtimes", "win-x64", "native");
            string managedRuntime = Path.Combine(runtimePack, "runtimes", "win-x64", "lib", "net11.0");
            Directory.CreateDirectory(native);
            Directory.CreateDirectory(managedRuntime);
            File.WriteAllText(Path.Combine(native, "hostfxr.dll"), "hostfxr");
            File.WriteAllText(Path.Combine(native, "hostpolicy.dll"), "hostpolicy");
            File.WriteAllText(Path.Combine(native, "coreclr.dll"), "coreclr");
            File.WriteAllText(Path.Combine(native, "clrjit.dll"), "clrjit");
            File.WriteAllText(Path.Combine(managedRuntime, "System.Runtime.dll"), "system-runtime");
            Directory.CreateDirectory(managed);
            File.WriteAllText(Path.Combine(managed, "Game.dll"), "game");
            File.WriteAllText(Path.Combine(managed, "Game.runtimeconfig.json"), "{}");
            File.WriteAllText(Path.Combine(managed, "Game.deps.json"), "{}");
            AppBundleStager.Stage(new AppBundleOptions
            {
                RuntimePackRoot = runtimePack,
                Rid = "win-x64",
                Tfm = "net11.0",
                ManagedAppDirectory = managed,
                DestinationDirectory = Destination,
                EntryAssembly = "Game.dll",
                Overwrite = true,
            });
        }

        public void Dispose()
        {
            if (Directory.Exists(Root))
            {
                Directory.Delete(Root, recursive: true);
            }
        }
    }

    private static async Task<(int Code, string Stdout, string Stderr)> RunAsync(params string[] args)
    {
        using StringWriter stdout = new();
        using StringWriter stderr = new();
        int code = await BuilderCli.RunAsync(args, stdout, stderr);
        return (code, stdout.ToString(), stderr.ToString());
    }

    [Fact]
    public async Task BundleVerifyReportsValidBundleAndDetectsTampering()
    {
        using BundleFixture fixture = new();
        (int code, string stdout, string stderr) = await RunAsync(
            "bundle", "verify", "--directory", fixture.Destination, "--json");
        Assert.Equal(0, code);
        Assert.Equal(string.Empty, stderr);
        using (JsonDocument document = JsonDocument.Parse(stdout))
        {
            Assert.Equal("bundle.verify", document.RootElement.GetProperty("command").GetString());
            Assert.True(document.RootElement.GetProperty("succeeded").GetBoolean());
            Assert.Equal("win-x64", document.RootElement.GetProperty("rid").GetString());
            Assert.Equal("net11.0", document.RootElement.GetProperty("tfm").GetString());
            Assert.Equal("Game.dll", document.RootElement.GetProperty("entryAssembly").GetString());
            Assert.True(document.RootElement.GetProperty("fileCount").GetInt32() > 0);
            Assert.True(document.RootElement.GetProperty("totalBytes").GetInt64() > 0);
        }

        (int humanCode, string humanOut, _) = await RunAsync(
            "bundle", "verify", "--directory", fixture.Destination);
        Assert.Equal(0, humanCode);
        Assert.Contains("Bundle OK:", humanOut);
        Assert.Contains("Runtime: win-x64 / net11.0", humanOut);

        (int eventCode, string eventOut, _) = await RunAsync(
            "bundle", "verify", "--directory", fixture.Destination, "--events");
        Assert.Equal(0, eventCode);
        string[] lines = eventOut.Split('\n', StringSplitOptions.RemoveEmptyEntries);
        Assert.Equal(2, lines.Length);
        Assert.True(SubprocessProtocol.TryParseLine(lines[0], out SubprocessEvent? started, out _));
        Assert.Equal(SubprocessEventType.Started, started!.Type);
        Assert.True(SubprocessProtocol.TryParseLine(lines[1], out SubprocessEvent? result, out _));
        Assert.Equal(SubprocessEventType.Result, result!.Type);
        Assert.True(result.Succeeded);

        File.WriteAllText(Path.Combine(fixture.Destination, "Game.dll"), "gamf");
        (int tamperedCode, string tamperedOut, string tamperedErr) = await RunAsync(
            "bundle", "verify", "--directory", fixture.Destination, "--json");
        Assert.Equal(1, tamperedCode);
        Assert.Equal(string.Empty, tamperedErr);
        using (JsonDocument document = JsonDocument.Parse(tamperedOut))
        {
            Assert.False(document.RootElement.GetProperty("succeeded").GetBoolean());
            JsonElement diagnostic = document.RootElement.GetProperty("diagnostics")[0];
            Assert.Equal("bundle.file-hash-mismatch", diagnostic.GetProperty("code").GetString());
        }

        (int usageCode, _, string usageErr) = await RunAsync("bundle", "verify");
        Assert.Equal(2, usageCode);
        Assert.Contains("--directory", usageErr);
    }

    [Fact]
    public async Task BundleStageCliStagesBundleAndRejectsMissingOptions()
    {
        using BundleFixture fixture = new();
        string runtimePack = Path.Combine(fixture.Root, "runtime-pack");
        string managed = Path.Combine(fixture.Root, "managed");
        string content = Path.Combine(fixture.Root, "content");
        Directory.CreateDirectory(content);
        File.WriteAllText(Path.Combine(content, "readme.txt"), "content");
        string staged = Path.Combine(fixture.Root, "staged-app");
        (int code, string stdout, string stderr) = await RunAsync(
            "bundle", "stage",
            "--runtime-pack", runtimePack,
            "--managed", managed,
            "--destination", staged,
            "--rid", "win-x64",
            "--tfm", "net11.0",
            "--entry", "Game.dll",
            "--content", content,
            "--json");
        Assert.Equal(0, code);
        Assert.Equal(string.Empty, stderr);
        using (JsonDocument document = JsonDocument.Parse(stdout))
        {
            Assert.Equal("bundle.stage", document.RootElement.GetProperty("command").GetString());
            Assert.True(document.RootElement.GetProperty("succeeded").GetBoolean());
            Assert.Equal("win-x64", document.RootElement.GetProperty("rid").GetString());
            Assert.Equal("net11.0", document.RootElement.GetProperty("tfm").GetString());
            Assert.Equal("Game.dll", document.RootElement.GetProperty("entryAssembly").GetString());
            Assert.Equal("Game.runtimeconfig.json", document.RootElement.GetProperty("runtimeConfig").GetString());
            Assert.True(document.RootElement.GetProperty("fileCount").GetInt32() > 0);
            Assert.True(document.RootElement.GetProperty("totalBytes").GetInt64() > 0);
        }
        AppBundleVerification verification = AppBundleVerifier.Verify(staged);
        Assert.True(verification.FileCount > 0);
        Assert.True(File.Exists(Path.Combine(staged, "Content", "readme.txt")));

        (int eventCode, string eventOut, _) = await RunAsync(
            "bundle", "stage",
            "-d", fixture.Destination,
            "--runtime-pack", runtimePack,
            "--managed", managed,
            "--rid", "win-x64",
            "--tfm", "net11.0",
            "--entry", "Game.dll",
            "--events");
        Assert.Equal(0, eventCode);
        string[] lines = eventOut.Split('\n', StringSplitOptions.RemoveEmptyEntries);
        Assert.Equal(2, lines.Length);
        Assert.True(SubprocessProtocol.TryParseLine(lines[0], out SubprocessEvent? started, out _));
        Assert.Equal(SubprocessEventType.Started, started!.Type);
        Assert.Equal("bundle.stage", started.TaskId);
        Assert.True(SubprocessProtocol.TryParseLine(lines[1], out SubprocessEvent? result, out _));
        Assert.True(result!.Succeeded);

        (int usageCode, _, string usageErr) = await RunAsync(
            "bundle", "stage", "--managed", managed);
        Assert.Equal(2, usageCode);
        Assert.Contains("--runtime-pack", usageErr);
    }
}
