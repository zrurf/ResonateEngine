using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class CliTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-cli-{Guid.NewGuid():N}");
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

    private static async Task<(int Code, string Stdout, string Stderr)> RunAsync(params string[] args)
    {
        using StringWriter stdout = new();
        using StringWriter stderr = new();
        int code = await BuilderCli.RunAsync(args, stdout, stderr);
        return (code, stdout.ToString(), stderr.ToString());
    }

    private static JsonDocument ParseJson(string stdout) => JsonDocument.Parse(stdout);

    private static JsonElement PackageElement(JsonDocument document, string section, string name)
    {
        return document.RootElement
            .GetProperty(section)
            .EnumerateArray()
            .Single(element => element.GetProperty("name").GetString() == name);
    }

    private static void WriteCommandProject(string root)
    {
        Write(root, "resonate.toml", """
            schema = 1
            [project]
            name = "CliDemo"
            [packages]
            include = ["packages"]
            """);
        Write(root, "packages/a/resonate.package.toml", """
            schema = 1
            [package]
            name = "a"
            dependencies = []
            [build]
            tool = "command"
            command = "dotnet"
            args = ["--version"]
            [build.artifacts]
            include = ["out.txt"]
            [build.cache]
            inputs = ["out.txt"]
            """);
        Write(root, "packages/a/out.txt", "artifact-a");
        Write(root, "packages/b/resonate.package.toml", """
            schema = 1
            [package]
            name = "b"
            dependencies = ["a"]
            [build]
            tool = "command"
            command = "dotnet"
            args = ["--version"]
            [build.artifacts]
            include = ["out.txt"]
            [build.cache]
            inputs = ["out.txt"]
            """);
        Write(root, "packages/b/out.txt", "artifact-b");
    }

    [Fact]
    public async Task CheckPlanAndBuildExposeStructuredReportsAndCachePredictions()
    {
        string root = CreateTempDirectory();
        try
        {
            WriteCommandProject(root);
            string cacheDirectory = Path.Combine(root, ".build", "test-cache");

            (int checkCode, string checkStdout, string checkStderr) = await RunAsync(
                "check",
                "--project",
                root,
                "--json");
            Assert.Equal(0, checkCode);
            Assert.Equal(string.Empty, checkStderr);
            using (JsonDocument check = ParseJson(checkStdout))
            {
                Assert.Equal("check", check.RootElement.GetProperty("command").GetString());
                Assert.True(check.RootElement.GetProperty("succeeded").GetBoolean());
                Assert.Equal("CliDemo", check.RootElement.GetProperty("project").GetProperty("name").GetString());
                Assert.Equal(2, check.RootElement.GetProperty("waves").GetArrayLength());
                JsonElement packageB = PackageElement(check, "packages", "b");
                Assert.Equal("a", packageB.GetProperty("dependencies")[0].GetString());
                Assert.Equal("command", packageB.GetProperty("tool").GetString());
            }

            (int planCode, string planStdout, string planStderr) = await RunAsync(
                "plan",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory,
                "--json");
            Assert.Equal(0, planCode);
            Assert.Equal(string.Empty, planStderr);
            string firstKey;
            using (JsonDocument plan = ParseJson(planStdout))
            {
                Assert.Equal("plan", plan.RootElement.GetProperty("command").GetString());
                Assert.True(plan.RootElement.GetProperty("succeeded").GetBoolean());
                Assert.Equal("dev", plan.RootElement.GetProperty("profile").GetString());
                JsonElement packageA = PackageElement(plan, "packages", "a");
                JsonElement cacheA = packageA.GetProperty("cache");
                Assert.Equal("miss", cacheA.GetProperty("status").GetString());
                firstKey = cacheA.GetProperty("key").GetString()!;
                Assert.Equal(64, firstKey.Length);
                JsonElement cacheB = PackageElement(plan, "packages", "b").GetProperty("cache");
                Assert.Equal("deferred", cacheB.GetProperty("status").GetString());
                Assert.Equal(
                    "dependency-artifacts-unavailable",
                    cacheB.GetProperty("reason").GetString());
                Assert.Equal(JsonValueKind.Null, cacheB.GetProperty("key").ValueKind);
            }

            (int buildCode, string buildStdout, string buildStderr) = await RunAsync(
                "build",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory,
                "--json");
            Assert.Equal(0, buildCode);
            Assert.Equal(string.Empty, buildStderr);
            using (JsonDocument build = ParseJson(buildStdout))
            {
                Assert.Equal("build", build.RootElement.GetProperty("command").GetString());
                Assert.True(build.RootElement.GetProperty("succeeded").GetBoolean());
                Assert.Equal("dev", build.RootElement.GetProperty("profile").GetString());
                JsonElement summary = build.RootElement.GetProperty("summary");
                Assert.Equal(2, summary.GetProperty("total").GetInt32());
                Assert.Equal(2, summary.GetProperty("succeeded").GetInt32());
                Assert.Equal(0, summary.GetProperty("failed").GetInt32());
                Assert.Equal(0, summary.GetProperty("cacheHits").GetInt32());
                JsonElement packageA = PackageElement(build, "packages", "a");
                Assert.Equal("succeeded", packageA.GetProperty("status").GetString());
                Assert.False(packageA.GetProperty("cacheHit").GetBoolean());
                Assert.Equal(firstKey, packageA.GetProperty("cacheKey").GetString());
                Assert.Equal(
                    "out.txt",
                    packageA.GetProperty("artifacts")[0].GetProperty("path").GetString());
                JsonElement packageB = PackageElement(build, "packages", "b");
                Assert.Equal("succeeded", packageB.GetProperty("status").GetString());
                Assert.Equal(64, packageB.GetProperty("cacheKey").GetString()!.Length);
            }

            (int planHitCode, string planHitStdout, _) = await RunAsync(
                "plan",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory,
                "--json");
            Assert.Equal(0, planHitCode);
            using (JsonDocument plan = ParseJson(planHitStdout))
            {
                JsonElement cacheA = PackageElement(plan, "packages", "a").GetProperty("cache");
                Assert.Equal("hit", cacheA.GetProperty("status").GetString());
                Assert.Equal(firstKey, cacheA.GetProperty("key").GetString());
            }

            (int secondBuildCode, string secondBuildStdout, _) = await RunAsync(
                "build",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory,
                "--json");
            Assert.Equal(0, secondBuildCode);
            using (JsonDocument build = ParseJson(secondBuildStdout))
            {
                Assert.Equal(2, build.RootElement.GetProperty("summary").GetProperty("cacheHits").GetInt32());
                Assert.True(PackageElement(build, "packages", "a").GetProperty("cacheHit").GetBoolean());
            }

            (int humanCode, string humanStdout, string humanStderr) = await RunAsync(
                "build",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory);
            Assert.Equal(0, humanCode);
            Assert.Equal(string.Empty, humanStderr);
            Assert.Contains("Build succeeded:", humanStdout);
            Assert.Contains("Waves: 2", humanStdout);
            Assert.Contains("[cache-hit] a", humanStdout);

            (int checkHumanCode, string checkHumanStdout, _) = await RunAsync(
                "check",
                "--project",
                root);
            Assert.Equal(0, checkHumanCode);
            Assert.Contains("Project CliDemo", checkHumanStdout);
            Assert.Contains("OK", checkHumanStdout);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task PlanDefersPluginTasksAndNoCacheDisablesLookup()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "TaskCliDemo"
                [packages]
                include = ["packages"]
                """);
            Write(root, "packages/task/resonate.package.toml", """
                schema = 1
                [package]
                name = "task-pkg"
                dependencies = []
                [build]
                tool = "task"
                task = "task://demo/emit"
                [build.artifacts]
                include = ["out.txt"]
                """);
            Write(root, "packages/task/out.txt", "task-artifact");

            (int code, string stdout, string stderr) = await RunAsync(
                "plan",
                "--project",
                root,
                "--json");
            Assert.Equal(0, code);
            Assert.Equal(string.Empty, stderr);
            using (JsonDocument plan = ParseJson(stdout))
            {
                JsonElement cache = PackageElement(plan, "packages", "task-pkg").GetProperty("cache");
                Assert.Equal("miss", cache.GetProperty("status").GetString());
                Assert.Equal(64, cache.GetProperty("key").GetString()!.Length);
                Assert.Equal("task://demo/emit", PackageElement(plan, "packages", "task-pkg").GetProperty("task").GetString());
            }

            (int noCacheCode, string noCacheStdout, _) = await RunAsync(
                "plan",
                "--project",
                root,
                "--no-cache",
                "--json");
            Assert.Equal(0, noCacheCode);
            using (JsonDocument plan = ParseJson(noCacheStdout))
            {
                JsonElement cache = PackageElement(plan, "packages", "task-pkg").GetProperty("cache");
                Assert.Equal("disabled", cache.GetProperty("status").GetString());
                Assert.False(cache.GetProperty("enabled").GetBoolean());
            }
        }
        finally
        {
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task CliReportsUsageManifestAndVersionResponses()
    {
        (int versionCode, string versionStdout, _) = await RunAsync("--version");
        Assert.Equal(0, versionCode);
        Assert.Equal("0.1.0\n", versionStdout.Replace("\r\n", "\n"));

        (int helpCode, string helpStdout, _) = await RunAsync("--help");
        Assert.Equal(0, helpCode);
        Assert.Contains("resonate-builder", helpStdout);

        (int usageCode, string usageStdout, string usageStderr) = await RunAsync(
            "build",
            "--bogus",
            "--json");
        Assert.Equal(2, usageCode);
        Assert.Equal(string.Empty, usageStderr);
        using (JsonDocument document = ParseJson(usageStdout))
        {
            Assert.False(document.RootElement.GetProperty("succeeded").GetBoolean());
            Assert.Equal(
                "cli.invalid-arguments",
                document.RootElement.GetProperty("diagnostics")[0].GetProperty("code").GetString());
        }

        (int usageHumanCode, _, string usageHumanStderr) = await RunAsync("check", "--profile", "dev");
        Assert.Equal(2, usageHumanCode);
        Assert.Contains("cli.invalid-arguments", usageHumanStderr);

        string emptyRoot = CreateTempDirectory();
        try
        {
            (int missingCode, string missingStdout, string missingStderr) = await RunAsync(
                "check",
                "--project",
                emptyRoot,
                "--json");
            Assert.Equal(1, missingCode);
            Assert.Equal(string.Empty, missingStderr);
            using JsonDocument document = ParseJson(missingStdout);
            Assert.False(document.RootElement.GetProperty("succeeded").GetBoolean());
            Assert.Equal(
                "manifest.not-found",
                document.RootElement.GetProperty("diagnostics")[0].GetProperty("code").GetString());
        }
        finally
        {
            DeleteDirectory(emptyRoot);
        }
    }

    [Fact]
    public async Task CliEventsEmitParseableProtocolStreamsForCheckPlanAndBuild()
    {
        static List<SubprocessEvent> ParseEvents(string stdout)
        {
            List<SubprocessEvent> events = [];
            foreach (string line in stdout
                .Replace("\r\n", "\n")
                .Split('\n', StringSplitOptions.RemoveEmptyEntries))
            {
                events.Add(SubprocessProtocol.ParseLine(line));
            }
            return events;
        }

        string root = CreateTempDirectory();
        try
        {
            WriteCommandProject(root);
            string cacheDirectory = Path.Combine(root, ".build", "events-cache");

            (int checkCode, string checkStdout, string checkStderr) = await RunAsync(
                "check",
                "--project",
                root,
                "--events");
            Assert.Equal(0, checkCode);
            Assert.Equal(string.Empty, checkStderr);
            List<SubprocessEvent> checkEvents = ParseEvents(checkStdout);
            Assert.Equal(SubprocessEventType.Started, checkEvents[0].Type);
            Assert.Equal(SubprocessEventType.Result, checkEvents[^1].Type);
            Assert.True(checkEvents[^1].Succeeded);
            Assert.Equal(0, checkEvents[^1].ExitCode);
            Assert.Equal("check", checkEvents[0].TaskId);
            string checkPlanId = checkEvents[0].PlanId!;
            Assert.Equal(2, checkEvents.Count(item => item.Type == SubprocessEventType.Progress));
            Assert.All(checkEvents, item =>
            {
                Assert.Equal(checkPlanId, item.PlanId);
                Assert.Equal("check", item.TaskId);
            });

            (int planCode, string planStdout, string planStderr) = await RunAsync(
                "plan",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory,
                "--events");
            Assert.Equal(0, planCode);
            Assert.Equal(string.Empty, planStderr);
            List<SubprocessEvent> planEvents = ParseEvents(planStdout);
            Assert.Equal(SubprocessEventType.Started, planEvents[0].Type);
            Assert.Equal(SubprocessEventType.Result, planEvents[^1].Type);
            Assert.Equal(2, planEvents.Count(item => item.Type == SubprocessEventType.Progress));
            Assert.Contains(
                planEvents,
                item => item.Type == SubprocessEventType.Progress
                    && item.Current == 2
                    && item.Total == 2
                    && item.Message!.Contains("cache=deferred", StringComparison.Ordinal));

            (int buildCode, string buildStdout, string buildStderr) = await RunAsync(
                "build",
                "--project",
                root,
                "--cache-dir",
                cacheDirectory,
                "--events");
            Assert.Equal(0, buildCode);
            Assert.Equal(string.Empty, buildStderr);
            List<SubprocessEvent> buildEvents = ParseEvents(buildStdout);
            Assert.Equal(SubprocessEventType.Started, buildEvents[0].Type);
            Assert.Equal(SubprocessEventType.Result, buildEvents[^1].Type);
            Assert.True(buildEvents[^1].Succeeded);
            Assert.Equal(0, buildEvents[^1].ExitCode);
            Assert.NotNull(buildEvents[^1].DurationMs);
            List<SubprocessEvent> progressEvents = buildEvents
                .Where(item => item.Type == SubprocessEventType.Progress)
                .ToList();
            Assert.Equal(2, progressEvents.Count);
            Assert.All(progressEvents, item =>
            {
                Assert.Equal(2, item.Total);
                Assert.NotNull(item.Message);
            });
            Assert.Equal(
                [1, 2],
                progressEvents.Select(item => item.Current!.Value).OrderBy(value => value).ToArray());
            List<SubprocessEvent> artifactEvents = buildEvents
                .Where(item => item.Type == SubprocessEventType.Artifact)
                .ToList();
            Assert.Equal(2, artifactEvents.Count);
            Assert.All(artifactEvents, item =>
            {
                Assert.NotNull(item.Artifact);
                Assert.StartsWith("artifact://", item.Artifact!.Uri);
                Assert.Equal(64, item.Artifact.Sha256!.Length);
            });

            (int usageCode, string usageStdout, string usageStderr) = await RunAsync(
                "build",
                "--events",
                "--bogus");
            Assert.Equal(2, usageCode);
            Assert.Equal(string.Empty, usageStderr);
            List<SubprocessEvent> usageEvents = ParseEvents(usageStdout);
            Assert.Equal(SubprocessEventType.Diagnostic, usageEvents[0].Type);
            Assert.Equal("cli.invalid-arguments", usageEvents[0].Diagnostic!.Code);
            Assert.Equal(SubprocessEventType.Result, usageEvents[^1].Type);
            Assert.False(usageEvents[^1].Succeeded);
            Assert.Equal(2, usageEvents[^1].ExitCode);

            (int conflictCode, _, _) = await RunAsync(
                "check",
                "--json",
                "--events");
            Assert.Equal(2, conflictCode);
        }
        finally
        {
            DeleteDirectory(root);
        }
    }
}
