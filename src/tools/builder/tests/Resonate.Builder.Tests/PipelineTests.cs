using Xunit;

namespace Resonate.Builder.Tests;

public class PipelineTests
{
    private static ValueTask Completed(PassContext context, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return ValueTask.CompletedTask;
    }

    [Fact]
    public async Task PipelinePlansWavesAndFlowsBlackboardData()
    {
        DelegatePass prepare = new(
            "prepare",
            PassScope.Global,
            [],
            ["x"],
            [],
            (context, _) =>
            {
                context.Blackboard.Set("x", 41);
                return ValueTask.CompletedTask;
            });
        DelegatePass computeA = new(
            "compute_a",
            PassScope.Global,
            ["x"],
            ["a"],
            ["prepare"],
            (context, _) =>
            {
                context.Blackboard.Set("a", context.Blackboard.Get<int>("x") + 1);
                return ValueTask.CompletedTask;
            });
        DelegatePass computeB = new(
            "compute_b",
            PassScope.Global,
            ["x"],
            ["b"],
            ["prepare"],
            (context, _) =>
            {
                context.Blackboard.Set("b", context.Blackboard.Get<int>("x") * 2);
                return ValueTask.CompletedTask;
            });
        DelegatePass combine = new(
            "combine",
            PassScope.Global,
            ["a", "b"],
            ["result"],
            ["compute_a", "compute_b"],
            (context, _) =>
            {
                int a = context.Blackboard.Get<int>("a");
                int b = context.Blackboard.Get<int>("b");
                context.Blackboard.Set("result", a + b);
                context.ReportDiagnostic("test.info", DiagnosticSeverity.Info, "combined");
                return ValueTask.CompletedTask;
            });

        Pipeline pipeline = Pipeline.Create(
            "demo",
            [prepare, computeA, computeB, combine]);
        PipelinePlan plan = pipeline.CreatePlan();
        Assert.Equal(3, plan.Waves.Count);
        Assert.Equal(["prepare"], plan.Waves[0]);
        Assert.Equal(["compute_a", "compute_b"], plan.Waves[1]);
        Assert.Equal(["combine"], plan.Waves[2]);
        Assert.Equal(["prepare", "compute_a", "compute_b", "combine"], plan.OrderedPassIds);

        Blackboard board = new();
        board.SetGlobal("config.mode", "test");
        PipelineReport report = await pipeline.ExecuteAsync(board);
        Assert.True(report.Succeeded);
        Assert.Equal(
            ["combine", "compute_a", "compute_b", "prepare"],
            report.Results.Select(result => result.PassId).ToArray());
        Assert.All(report.Results, result => Assert.Equal(PassStatus.Succeeded, result.Status));
        Assert.True(board.TryGetGlobal("result", out int result));
        Assert.Equal(124, result);
        Assert.Contains(
            report.Diagnostics,
            diagnostic => diagnostic.Code == "test.info" && diagnostic.PassId == "combine");
    }

    [Fact]
    public async Task IndependentPassesInOneWaveRunConcurrently()
    {
        TaskCompletionSource<bool> aStarted = new(TaskCreationOptions.RunContinuationsAsynchronously);
        TaskCompletionSource<bool> bStarted = new(TaskCreationOptions.RunContinuationsAsynchronously);
        DelegatePass a = new(
            "a",
            PassScope.Global,
            [],
            ["a"],
            [],
            async (context, cancellationToken) =>
            {
                aStarted.TrySetResult(true);
                await bStarted.Task.WaitAsync(TimeSpan.FromSeconds(5), cancellationToken);
                context.Blackboard.Set("a", 1);
            });
        DelegatePass b = new(
            "b",
            PassScope.Global,
            [],
            ["b"],
            [],
            async (context, cancellationToken) =>
            {
                bStarted.TrySetResult(true);
                await aStarted.Task.WaitAsync(TimeSpan.FromSeconds(5), cancellationToken);
                context.Blackboard.Set("b", 2);
            });
        Pipeline pipeline = Pipeline.Create("parallel", [a, b]);
        PipelinePlan plan = pipeline.CreatePlan();
        Assert.Single(plan.Waves);
        Assert.Equal(["a", "b"], plan.Waves[0]);
        PipelineReport report = await pipeline.ExecuteAsync();
        Assert.True(report.Succeeded);
    }

    [Fact]
    public void ConflictingPassesRequireOrderingPath()
    {
        DelegatePass writerA = new(
            "writer_a", PassScope.Global, [], ["shared"], [], Completed);
        DelegatePass writerB = new(
            "writer_b", PassScope.Global, [], ["shared"], [], Completed);
        BuilderException conflict = Assert.Throws<BuilderException>(
            () => Pipeline.Create("conflict", [writerA, writerB]).CreatePlan());
        Assert.Equal("pipeline.unordered-conflict", conflict.Code);

        DelegatePass reader = new(
            "reader", PassScope.Global, ["shared"], [], [], Completed);
        BuilderException readWrite = Assert.Throws<BuilderException>(
            () => Pipeline.Create("rw", [writerA, reader]).CreatePlan());
        Assert.Equal("pipeline.unordered-conflict", readWrite.Code);

        DelegatePass ordered = new(
            "writer_b", PassScope.Global, [], ["shared"], ["writer_a"], Completed);
        PipelinePlan plan = Pipeline.Create("ordered", [writerA, ordered]).CreatePlan();
        Assert.Equal(2, plan.Waves.Count);

        DelegatePass pkgWriter = new(
            "pkg_writer", PassScope.Package("pkg"), [], ["shared"], [], Completed);
        BuilderException packageVsGlobal = Assert.Throws<BuilderException>(
            () => Pipeline.Create("global-conflict", [writerA, pkgWriter]).CreatePlan());
        Assert.Equal("pipeline.unordered-conflict", packageVsGlobal.Code);
    }

    [Fact]
    public async Task DisjointPackageScopesAreIsolated()
    {
        DelegatePass writerA = new(
            "writer_a",
            PassScope.Package("pkg-a"),
            [],
            ["value"],
            [],
            (context, _) =>
            {
                context.Blackboard.Set("value", 10);
                return ValueTask.CompletedTask;
            });
        DelegatePass writerB = new(
            "writer_b",
            PassScope.Package("pkg-b"),
            [],
            ["value"],
            [],
            (context, _) =>
            {
                context.Blackboard.Set("value", 20);
                return ValueTask.CompletedTask;
            });
        DelegatePass readerA = new(
            "reader_a",
            PassScope.Package("pkg-a"),
            ["value", "config.flag"],
            ["observed"],
            ["writer_a"],
            (context, _) =>
            {
                context.Blackboard.Set(
                    "observed",
                    $"{context.Blackboard.Get<int>("value")}:{context.Blackboard.Get<string>("config.flag")}");
                return ValueTask.CompletedTask;
            });
        Pipeline pipeline = Pipeline.Create("scopes", [writerA, writerB, readerA]);
        PipelinePlan plan = pipeline.CreatePlan();
        Assert.Equal(["writer_a", "writer_b"], plan.Waves[0]);
        Assert.Equal(["reader_a"], plan.Waves[1]);

        Blackboard board = new();
        board.SetGlobal("config.flag", "on");
        PipelineReport report = await pipeline.ExecuteAsync(board);
        Assert.True(report.Succeeded);
        Assert.True(board.TryGetScoped(PassScope.Package("pkg-a"), "value", out int valueA));
        Assert.Equal(10, valueA);
        Assert.True(board.TryGetScoped(PassScope.Package("pkg-b"), "value", out int valueB));
        Assert.Equal(20, valueB);
        Assert.True(board.TryGetScoped(PassScope.Package("pkg-a"), "observed", out string? observed));
        Assert.Equal("10:on", observed);
    }

    [Fact]
    public async Task UndeclaredAccessFailsPassWithDiagnostic()
    {
        DelegatePass undeclaredRead = new(
            "bad_read",
            PassScope.Global,
            [],
            [],
            [],
            (context, _) =>
            {
                context.Blackboard.Get<int>("secret");
                return ValueTask.CompletedTask;
            });
        DelegatePass undeclaredWrite = new(
            "bad_write",
            PassScope.Global,
            [],
            [],
            [],
            (context, _) =>
            {
                context.Blackboard.Set("secret", 1);
                return ValueTask.CompletedTask;
            });
        Pipeline pipeline = Pipeline.Create("declared", [undeclaredRead, undeclaredWrite]);
        PipelineReport report = await pipeline.ExecuteAsync();
        Assert.False(report.Succeeded);
        Assert.Equal(PassStatus.Failed, report.Results[0].Status);
        Assert.Equal("blackboard.undeclared-read", report.Results[0].ErrorCode);
        Assert.Equal(PassStatus.Failed, report.Results[1].Status);
        Assert.Equal("blackboard.undeclared-write", report.Results[1].ErrorCode);
        Assert.Contains(report.Diagnostics, diagnostic => diagnostic.Code == "blackboard.undeclared-read");
    }

    [Fact]
    public async Task FailuresPropagateToDependentsWhileIndependentPassesContinue()
    {
        DelegatePass failing = new(
            "failing",
            PassScope.Global,
            [],
            [],
            [],
            (_, _) => throw new BuilderException("test.failure", "boom"));
        DelegatePass dependent = new(
            "dependent",
            PassScope.Global,
            [],
            ["done"],
            ["failing"],
            (context, _) =>
            {
                context.Blackboard.Set("done", true);
                return ValueTask.CompletedTask;
            });
        DelegatePass independent = new(
            "independent",
            PassScope.Global,
            [],
            ["other"],
            [],
            (context, _) =>
            {
                context.Blackboard.Set("other", true);
                return ValueTask.CompletedTask;
            });
        DelegatePass reportsError = new(
            "reports_error",
            PassScope.Global,
            [],
            [],
            [],
            (context, _) =>
            {
                context.ReportDiagnostic("test.error", DiagnosticSeverity.Error, "bad");
                return ValueTask.CompletedTask;
            });
        Pipeline pipeline = Pipeline.Create(
            "failure",
            [failing, dependent, independent, reportsError]);
        PipelineReport report = await pipeline.ExecuteAsync();
        Assert.False(report.Succeeded);
        PassResult failingResult = report.Results.Single(result => result.PassId == "failing");
        Assert.Equal(PassStatus.Failed, failingResult.Status);
        Assert.Equal("test.failure", failingResult.ErrorCode);
        PassResult dependentResult = report.Results.Single(result => result.PassId == "dependent");
        Assert.Equal(PassStatus.Skipped, dependentResult.Status);
        Assert.Equal("pass.skipped", dependentResult.ErrorCode);
        Assert.Equal(
            PassStatus.Succeeded,
            report.Results.Single(result => result.PassId == "independent").Status);
        Assert.Equal(
            PassStatus.Failed,
            report.Results.Single(result => result.PassId == "reports_error").Status);
    }

    [Fact]
    public void PipelineRejectsUnknownDependenciesAndCycles()
    {
        DelegatePass missing = new(
            "missing", PassScope.Global, [], [], ["does_not_exist"], Completed);
        Assert.Equal(
            "pipeline.unknown-dependency",
            Assert.Throws<BuilderException>(() => Pipeline.Create("p", [missing]).CreatePlan()).Code);

        DelegatePass a = new("a", PassScope.Global, [], [], ["b"], Completed);
        DelegatePass b = new("b", PassScope.Global, [], [], ["a"], Completed);
        Assert.Equal(
            "pipeline.cycle",
            Assert.Throws<BuilderException>(() => Pipeline.Create("p", [a, b]).CreatePlan()).Code);
        Assert.Equal(
            "pipeline.duplicate-pass",
            Assert.Throws<BuilderException>(
                () => Pipeline.Create("p", [a, new DelegatePass("a", PassScope.Global, [], [], [], Completed)])).Code);
    }
}
