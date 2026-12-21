using Xunit;

namespace Resonate.Builder.Tests;

public class TaskRegistryTests
{
    private static ValueTask Completed(PassContext context, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return ValueTask.CompletedTask;
    }

    private static ResourceUri TaskUri(string path) => ResourceUri.Parse($"task://{path}");

    private static BuilderTask MakeTask(string path, params string[] dependencies)
    {
        DelegatePass pass = new(
            "noop",
            PassScope.Global,
            [],
            [],
            [],
            Completed);
        Pipeline pipeline = Pipeline.Create($"pipeline-{path}", [pass]);
        return new BuilderTask(
            TaskUri(path),
            pipeline,
            dependencies.Select(dependency => TaskUri(dependency)));
    }

    [Fact]
    public void TaskRegistryPlansDependenciesAliasesAndCycles()
    {
        TaskRegistry registry = new();
        registry.Register(MakeTask("pkg/base"));
        registry.Register(MakeTask("pkg/tools"));
        registry.Register(MakeTask("pkg/core", "pkg/base"));
        registry.Register(MakeTask("pkg/app", "pkg/core"));
        registry.RegisterAlias("build-app", TaskUri("pkg/app"));

        Assert.Equal(TaskUri("pkg/app"), registry.ResolveTaskUri("build-app"));
        Assert.Equal(TaskUri("pkg/app"), registry.ResolveTaskUri("task://pkg/app"));

        TaskPlan all = registry.CreatePlan();
        string[][] allWaves = all.Waves
            .Select(wave => wave.Select(uri => uri.ToString()).ToArray())
            .ToArray();
        Assert.Equal(
            [
                ["task://pkg/base", "task://pkg/tools"],
                ["task://pkg/core"],
                ["task://pkg/app"],
            ],
            allWaves);
        Assert.Equal(
            ["task://pkg/base", "task://pkg/tools", "task://pkg/core", "task://pkg/app"],
            all.OrderedTasks.Select(uri => uri.ToString()).ToArray());

        TaskPlan selected = registry.CreatePlan(["build-app"]);
        string[][] selectedWaves = selected.Waves
            .Select(wave => wave.Select(uri => uri.ToString()).ToArray())
            .ToArray();
        Assert.Equal(
            [
                ["task://pkg/base"],
                ["task://pkg/core"],
                ["task://pkg/app"],
            ],
            selectedWaves);

        BuilderException duplicate = Assert.Throws<BuilderException>(
            () => registry.Register(MakeTask("pkg/base")));
        Assert.Equal("task.duplicate", duplicate.Code);

        BuilderException badAlias = Assert.Throws<BuilderException>(
            () => registry.RegisterAlias("bad", TaskUri("pkg/missing")));
        Assert.Equal("task.alias-target", badAlias.Code);
        BuilderException nonTaskAlias = Assert.Throws<BuilderException>(
            () => registry.RegisterAlias("bad", ResourceUri.Parse("pipeline://x")));
        Assert.Equal("task.alias-target", nonTaskAlias.Code);
        BuilderException unknown = Assert.Throws<BuilderException>(
            () => registry.ResolveTaskUri("missing"));
        Assert.Equal("task.unknown", unknown.Code);

        TaskRegistry unknownDependency = new();
        unknownDependency.Register(MakeTask("pkg/app", "pkg/missing"));
        BuilderException missing = Assert.Throws<BuilderException>(
            () => unknownDependency.CreatePlan());
        Assert.Equal("task.unknown-dependency", missing.Code);

        TaskRegistry cyclic = new();
        cyclic.Register(MakeTask("pkg/a", "pkg/b"));
        cyclic.Register(MakeTask("pkg/b", "pkg/a"));
        BuilderException cycle = Assert.Throws<BuilderException>(() => cyclic.CreatePlan());
        Assert.Equal("task.cycle", cycle.Code);

        TaskRegistry selfCycle = new();
        selfCycle.Register(MakeTask("pkg/self", "pkg/self"));
        BuilderException self = Assert.Throws<BuilderException>(() => selfCycle.CreatePlan());
        Assert.Equal("task.cycle", self.Code);
    }

    [Fact]
    public async Task TaskRegistryExecutesWavesIsolatesBlackboardsAndSkipsDependents()
    {
        bool[] flags = new bool[2];
        DelegatePass basePass = new(
            "base",
            PassScope.Global,
            ["config.mode"],
            ["base.value"],
            [],
            (context, cancellationToken) =>
            {
                Assert.Equal("test", context.Blackboard.Get<string>("config.mode"));
                context.Blackboard.Set("base.value", 41);
                flags[0] = true;
                return Completed(context, cancellationToken);
            });
        DelegatePass toolPass = new(
            "tool",
            PassScope.Global,
            ["config.mode"],
            ["tool.value"],
            [],
            (context, cancellationToken) =>
            {
                Assert.Equal("test", context.Blackboard.Get<string>("config.mode"));
                context.Blackboard.Set("tool.value", 1);
                return Completed(context, cancellationToken);
            });
        DelegatePass corePass = new(
            "core",
            PassScope.Global,
            ["base.value"],
            ["core.value"],
            [],
            (context, cancellationToken) =>
            {
                Assert.True(flags[0], "dependency wave must complete before dependent task");
                Assert.False(context.Blackboard.TryGet<int>("base.value", out _));
                context.ReportDiagnostic("test.core-failed", DiagnosticSeverity.Error, "intentional");
                return Completed(context, cancellationToken);
            });
        DelegatePass appPass = new(
            "app",
            PassScope.Global,
            [],
            ["app.value"],
            [],
            (context, cancellationToken) =>
            {
                flags[1] = true;
                context.Blackboard.Set("app.value", 1);
                return Completed(context, cancellationToken);
            });

        TaskRegistry registry = new();
        registry.Register(new BuilderTask(
            TaskUri("pkg/base"),
            Pipeline.Create("base", [basePass])));
        registry.Register(new BuilderTask(
            TaskUri("pkg/tools"),
            Pipeline.Create("tools", [toolPass])));
        registry.Register(new BuilderTask(
            TaskUri("pkg/core"),
            Pipeline.Create("core", [corePass]),
            [TaskUri("pkg/base")]));
        registry.Register(new BuilderTask(
            TaskUri("pkg/app"),
            Pipeline.Create("app", [appPass]),
            [TaskUri("pkg/core")]));

        ConfigMap config = new();
        config.Set("config.mode", "test");
        TaskExecutionReport report = await registry.ExecuteAllAsync(config);

        Assert.False(report.Succeeded);
        Assert.False(flags[1]);
        Assert.Equal(
            [
                "task://pkg/base",
                "task://pkg/tools",
                "task://pkg/core",
                "task://pkg/app",
            ],
            report.Results.Select(result => result.TaskUri.ToString()).ToArray());
        Assert.Equal(
            [
                TaskStatus.Succeeded,
                TaskStatus.Succeeded,
                TaskStatus.Failed,
                TaskStatus.Skipped,
            ],
            report.Results.Select(result => result.Status).ToArray());
        Assert.Equal("task.dependency-skipped", report.Results[3].ErrorCode);
        Assert.NotNull(report.Results[2].Report);
        Assert.Contains(
            report.Diagnostics,
            diagnostic => diagnostic.Code == "test.core-failed"
                && diagnostic.Severity == DiagnosticSeverity.Error);
        Assert.Contains(
            report.Diagnostics,
            diagnostic => diagnostic.Code == "task.dependency-skipped"
                && diagnostic.Severity == DiagnosticSeverity.Warning);

        TaskExecutionReport selected = await registry.ExecuteAsync("task://pkg/tools", config);
        Assert.True(selected.Succeeded);
        Assert.Single(selected.Results);
        Assert.Equal(TaskUri("pkg/tools"), selected.Results[0].TaskUri);
    }
}
