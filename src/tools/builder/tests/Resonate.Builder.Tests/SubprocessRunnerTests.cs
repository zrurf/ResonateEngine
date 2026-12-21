using Xunit;

namespace Resonate.Builder.Tests;

public class SubprocessRunnerTests
{
    private static (string FileName, string[] Arguments) CommandForScript(string scriptPath)
    {
        return OperatingSystem.IsWindows()
            ? ("cmd", ["/c", scriptPath])
            : ("/bin/sh", [scriptPath]);
    }

    private static string WriteScript(
        string workingDirectory,
        IEnumerable<SubprocessEvent> events,
        int exitCode = 0,
        string? rawLine = null)
    {
        bool windows = OperatingSystem.IsWindows();
        string path = Path.Combine(workingDirectory, windows ? "run.cmd" : "run.sh");
        List<string> lines = [];
        if (windows)
        {
            lines.Add("@echo off");
            if (rawLine is not null)
            {
                lines.Add($"echo {rawLine}");
            }
            foreach (SubprocessEvent subprocessEvent in events)
            {
                lines.Add($"echo {SubprocessProtocol.Serialize(subprocessEvent)}");
            }
            lines.Add($"exit /b {exitCode}");
            File.WriteAllText(path, string.Join("\r\n", lines) + "\r\n");
        }
        else
        {
            lines.Add("#!/bin/sh");
            if (rawLine is not null)
            {
                lines.Add($"printf '%s\\n' '{rawLine.Replace("'", "'\\''")}'");
            }
            foreach (SubprocessEvent subprocessEvent in events)
            {
                string serialized = SubprocessProtocol.Serialize(subprocessEvent)
                    .Replace("'", "'\\''");
                lines.Add($"printf '%s\\n' '{serialized}'");
            }
            lines.Add($"exit {exitCode}");
            File.WriteAllText(path, string.Join("\n", lines) + "\n");
        }
        return path;
    }

    [Fact]
    public async Task StructuredRunnerStreamsEventsPublishesSummaryAndResolvesArtifacts()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-subprocess-runner-{Guid.NewGuid():N}");
        Directory.CreateDirectory(root);
        try
        {
            string artifactPath = Path.Combine(root, "out.txt");
            File.WriteAllText(artifactPath, "hello");
            string sha256 = PackageArtifactUtilities.Sha256File(artifactPath);
            SubprocessArtifact artifact = new(
                "artifact://unit/out.txt",
                "out.txt",
                5,
                sha256);
            BuilderDiagnostic warning = new(
                "unit.warning",
                DiagnosticSeverity.Warning,
                "careful");
            SubprocessEvent[] stream =
            [
                SubprocessEvent.Started("plan-1", "task-1", "start"),
                SubprocessEvent.Progress(1, 2, "half", "plan-1", "task-1"),
                SubprocessEvent.FromArtifact(artifact, "plan-1", "task-1"),
                SubprocessEvent.FromDiagnostic(warning, "plan-1", "task-1"),
                SubprocessEvent.Completed(true, 0, 42, "plan-1", "task-1", "done"),
            ];
            string script = WriteScript(root, stream);
            (string fileName, string[] arguments) = CommandForScript(script);
            List<SubprocessEvent> observed = [];
            Blackboard board = new();
            SubprocessRunResult run = await SubprocessProcessRunner.RunAsync(
                new ProcessRequest(fileName, arguments, root),
                new SubprocessRunnerOptions
                {
                    Blackboard = board,
                    OnEvent = subprocessEvent =>
                    {
                        lock (observed)
                        {
                            observed.Add(subprocessEvent);
                        }
                    },
                });
            Assert.True(run.Process.Succeeded, run.Process.StandardError);
            Assert.True(run.Succeeded);
            SubprocessRunSummary summary = run.RequireSummary();
            Assert.Equal("plan-1", summary.PlanId);
            Assert.Equal("task-1", summary.TaskId);
            Assert.True(summary.Succeeded);
            Assert.Equal(42, summary.DurationMs);
            Assert.Equal(1, summary.Completed);
            Assert.Equal(2, summary.Total);
            Assert.Equal([warning], summary.Diagnostics);
            Assert.Equal([artifact], summary.Artifacts);
            Assert.Equal(stream.Length, observed.Count);
            Assert.True(board.TryGetGlobal<string>("subprocess.planId", out string? planId));
            Assert.Equal("plan-1", planId);
            Assert.True(board.TryGetGlobal<bool>("subprocess.succeeded", out bool succeeded));
            Assert.True(succeeded);
            Assert.True(board.TryGetGlobal<IReadOnlyList<SubprocessArtifact>>(
                "subprocess.artifacts",
                out IReadOnlyList<SubprocessArtifact>? artifacts));
            Assert.Equal([artifact], artifacts);

            IReadOnlyList<PackageArtifact> resolved =
                SubprocessArtifactResolver.ResolveFileArtifacts(
                    run.RequireSummary().Artifacts,
                    root);
            PackageArtifact file = Assert.Single(resolved);
            Assert.Equal("out.txt", file.RelativePath);
            Assert.Equal(5, file.Size);
            Assert.Equal(sha256, file.Sha256);

            SubprocessArtifact wrongSize = artifact with { Size = 6 };
            BuilderException sizeError = Assert.Throws<BuilderException>(() =>
                SubprocessArtifactResolver.ResolveFileArtifacts([wrongSize], root));
            Assert.Equal("process.artifact-mismatch", sizeError.Code);
            SubprocessArtifact wrongHash = artifact with { Sha256 = new string('0', 64) };
            BuilderException hashError = Assert.Throws<BuilderException>(() =>
                SubprocessArtifactResolver.ResolveFileArtifacts([wrongHash], root));
            Assert.Equal("process.artifact-mismatch", hashError.Code);
            SubprocessArtifact escaped = artifact with { RelativePath = "../escape.txt" };
            BuilderException pathError = Assert.Throws<BuilderException>(() =>
                SubprocessArtifactResolver.ResolveFileArtifacts([escaped], root));
            Assert.Equal("process.artifact-invalid", pathError.Code);
            SubprocessArtifact missing = artifact with
            {
                Uri = "artifact://unit/missing.txt",
                RelativePath = "missing.txt",
                Size = null,
                Sha256 = null,
            };
            BuilderException missingError = Assert.Throws<BuilderException>(() =>
                SubprocessArtifactResolver.ResolveFileArtifacts([missing], root));
            Assert.Equal("process.artifact-missing", missingError.Code);
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [Fact]
    public async Task StructuredRunnerReportsMissingResultAndExitCodeMismatch()
    {
        string root = Path.Combine(
            Path.GetTempPath(),
            $"resonate-subprocess-runner-errors-{Guid.NewGuid():N}");
        Directory.CreateDirectory(root);
        try
        {
            string missingScript = WriteScript(root, [], rawLine: "plain output");
            (string fileName, string[] arguments) = CommandForScript(missingScript);
            SubprocessRunResult missing = await SubprocessProcessRunner.RunAsync(
                new ProcessRequest(fileName, arguments, root));
            Assert.True(missing.Process.Succeeded);
            Assert.Null(missing.Summary);
            Assert.False(missing.Succeeded);
            Assert.Contains(missing.Diagnostics, diagnostic =>
                diagnostic.Code == "process.protocol-invalid");
            Assert.Contains(missing.Diagnostics, diagnostic =>
                diagnostic.Code == "process.result-missing");
            BuilderException error = Assert.Throws<BuilderException>(() => missing.RequireSummary());
            Assert.Equal("process.result-missing", error.Code);

            string mismatchScript = WriteScript(
                root,
                [SubprocessEvent.Completed(true, 0, 5, "plan-2", "task-2")],
                exitCode: 3);
            (fileName, arguments) = CommandForScript(mismatchScript);
            SubprocessRunResult mismatch = await SubprocessProcessRunner.RunAsync(
                new ProcessRequest(fileName, arguments, root));
            Assert.False(mismatch.Process.Succeeded);
            Assert.NotNull(mismatch.Summary);
            Assert.False(mismatch.Succeeded);
            Assert.Contains(mismatch.Diagnostics, diagnostic =>
                diagnostic.Code == "process.protocol-invalid"
                && diagnostic.Message.Contains("exitCode", StringComparison.Ordinal));
            Assert.Contains(mismatch.Diagnostics, diagnostic =>
                diagnostic.Code == "process.protocol-invalid"
                && diagnostic.Message.Contains("process status", StringComparison.Ordinal));
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }
}
