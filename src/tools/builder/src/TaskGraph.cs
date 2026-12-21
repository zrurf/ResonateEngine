namespace Resonate.Builder;

/// <summary>Registered build task backed by a pipeline and task dependencies.</summary>
public sealed class BuilderTask
{
    public BuilderTask(
        ResourceUri uri,
        Pipeline pipeline,
        IEnumerable<ResourceUri>? dependsOn = null,
        ConfigSchema? configSchema = null)
    {
        ArgumentNullException.ThrowIfNull(uri);
        ArgumentNullException.ThrowIfNull(pipeline);
        if (!string.Equals(uri.Scheme, "task", StringComparison.Ordinal))
        {
            throw new BuilderException(
                "task.invalid-uri",
                $"task URI must use scheme 'task://', got '{uri}'");
        }
        Uri = uri;
        Pipeline = pipeline;
        DependsOn = dependsOn is null ? [] : dependsOn.ToList();
        ConfigSchema = configSchema;
    }

    public ResourceUri Uri { get; }

    public Pipeline Pipeline { get; }

    public IReadOnlyList<ResourceUri> DependsOn { get; }

    public ConfigSchema? ConfigSchema { get; }
}

/// <summary>Deterministic task execution waves derived from task dependencies.</summary>
public sealed class TaskPlan
{
    internal TaskPlan(IReadOnlyList<IReadOnlyList<ResourceUri>> waves)
    {
        Waves = waves;
        OrderedTasks = waves.SelectMany(wave => wave).ToList();
    }

    public IReadOnlyList<IReadOnlyList<ResourceUri>> Waves { get; }

    public IReadOnlyList<ResourceUri> OrderedTasks { get; }
}

public enum TaskStatus
{
    Succeeded,
    Failed,
    Skipped,
}

/// <summary>Well-known global blackboard keys read by callers after task execution.</summary>
public static class TaskOutputKeys
{
    public const string Artifacts = "task.artifacts";
}

public sealed record TaskExecutionResult(
    ResourceUri TaskUri,
    TaskStatus Status,
    PipelineReport? Report = null,
    string? ErrorCode = null,
    string? ErrorMessage = null,
    IReadOnlyDictionary<string, object?>? Outputs = null);

public sealed class TaskExecutionReport
{
    public TaskExecutionReport(
        TaskPlan plan,
        IReadOnlyList<TaskExecutionResult> results,
        IReadOnlyList<BuilderDiagnostic> diagnostics)
    {
        Plan = plan;
        Results = results;
        Diagnostics = diagnostics;
    }

    public TaskPlan Plan { get; }

    public IReadOnlyList<TaskExecutionResult> Results { get; }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics { get; }

    public bool Succeeded =>
        Results.All(result => result.Status == TaskStatus.Succeeded)
        && Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);
}
