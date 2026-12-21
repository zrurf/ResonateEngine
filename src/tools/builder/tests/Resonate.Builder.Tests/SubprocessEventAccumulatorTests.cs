using Xunit;

namespace Resonate.Builder.Tests;

public class SubprocessEventAccumulatorTests
{
    [Fact]
    public void AccumulatorReconstructsSummaryAndPublishesToBlackboard()
    {
        BuilderDiagnostic warning = new(
            "build.warning",
            DiagnosticSeverity.Warning,
            "slow package",
            "pkg");
        SubprocessArtifact artifact = new(
            "artifact://pkg/out.dll",
            "out.dll",
            128,
            new string('b', 64));
        SubprocessEvent[] events =
        [
            SubprocessEvent.Started("plan-7", "build", "start"),
            SubprocessEvent.Progress(1, 2, "pkg", "plan-7", "build"),
            SubprocessEvent.FromDiagnostic(warning, "plan-7", "build"),
            SubprocessEvent.FromArtifact(artifact, "plan-7", "build"),
            SubprocessEvent.Progress(2, 2, "other", "plan-7", "build"),
            SubprocessEvent.Completed(true, 0, 250, "plan-7", "build", "done"),
        ];
        SubprocessEventAccumulator accumulator = new();
        foreach (SubprocessEvent subprocessEvent in events)
        {
            accumulator.ConsumeLine(SubprocessProtocol.Serialize(subprocessEvent));
        }
        accumulator.ConsumeOutputLine(new ProcessOutputLine(ProcessStream.StandardError, "raw log line"));

        SubprocessRunSummary summary = accumulator.BuildSummary();
        Assert.Equal("plan-7", summary.PlanId);
        Assert.Equal("build", summary.TaskId);
        Assert.True(summary.Succeeded);
        Assert.Equal(0, summary.ExitCode);
        Assert.Equal(250, summary.DurationMs);
        Assert.Equal(2, summary.Completed);
        Assert.Equal(2, summary.Total);
        Assert.Equal([warning], summary.Diagnostics);
        Assert.Equal([artifact], summary.Artifacts);
        Assert.Equal(new[] { warning }, accumulator.Diagnostics);
        Assert.Equal(events.Length, accumulator.Events.Count);

        Blackboard board = new();
        accumulator.PublishToBlackboard(board);
        Assert.True(board.TryGetGlobal<string>("subprocess.planId", out string? planId));
        Assert.Equal("plan-7", planId);
        Assert.True(board.TryGetGlobal<string>("subprocess.taskId", out string? taskId));
        Assert.Equal("build", taskId);
        Assert.True(board.TryGetGlobal<bool>("subprocess.succeeded", out bool succeeded));
        Assert.True(succeeded);
        Assert.True(board.TryGetGlobal<int>("subprocess.exitCode", out int exitCode));
        Assert.Equal(0, exitCode);
        Assert.True(board.TryGetGlobal<IReadOnlyList<SubprocessArtifact>>(
            "subprocess.artifacts",
            out IReadOnlyList<SubprocessArtifact>? artifacts));
        Assert.Equal([artifact], artifacts);
    }

    [Fact]
    public void AccumulatorCollectsProtocolViolationsAndRequiresResult()
    {
        SubprocessEventAccumulator accumulator = new();
        accumulator.ConsumeLine("not-json");
        accumulator.Consume(SubprocessEvent.Started("plan-a", "build"));
        accumulator.Consume(SubprocessEvent.Started("plan-a", "build"));
        accumulator.Consume(SubprocessEvent.Progress(1, 2, "one", "plan-b", "build"));
        accumulator.Consume(SubprocessEvent.Progress(3, 3, "three", "plan-a", "build"));
        accumulator.Consume(SubprocessEvent.Progress(2, 3, "regressed", "plan-a", "build"));
        accumulator.Consume(
            new SubprocessEvent
            {
                Type = SubprocessEventType.Progress,
                Protocol = 2,
                Current = 1,
                Total = 1,
            });

        Assert.False(accumulator.TryBuildSummary(out SubprocessRunSummary? missing, out BuilderDiagnostic? error));
        Assert.Null(missing);
        Assert.Equal("process.result-missing", error!.Code);
        BuilderException missingException = Assert.Throws<BuilderException>(() => accumulator.BuildSummary());
        Assert.Equal("process.result-missing", missingException.Code);
        Assert.Contains(accumulator.Diagnostics, item => item.Message.Contains("planId", StringComparison.Ordinal));
        Assert.Contains(accumulator.Diagnostics, item => item.Message.Contains("started event", StringComparison.Ordinal));
        Assert.Contains(accumulator.Diagnostics, item => item.Message.Contains("total changed", StringComparison.Ordinal));
        Assert.Contains(accumulator.Diagnostics, item => item.Message.Contains("regressed", StringComparison.Ordinal));
        Assert.Contains(accumulator.Diagnostics, item => item.Message.Contains("protocol version", StringComparison.Ordinal));

        accumulator.Consume(SubprocessEvent.Completed(false, 3, 10, "plan-a", "build"));
        accumulator.Consume(SubprocessEvent.Completed(true, 0, 10, "plan-a", "build"));
        SubprocessRunSummary summary = accumulator.BuildSummary();
        Assert.False(summary.Succeeded);
        Assert.Equal(3, summary.ExitCode);
        Assert.Contains(accumulator.Diagnostics, item => item.Message.Contains("result event", StringComparison.Ordinal));
    }
}
