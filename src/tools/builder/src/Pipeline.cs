namespace Resonate.Builder;

public enum PassStatus
{
    Succeeded,
    Failed,
    Skipped,
}

public sealed record PassResult(
    string PassId,
    PassStatus Status,
    string? ErrorCode = null,
    string? ErrorMessage = null);

public sealed class PipelinePlan
{
    internal PipelinePlan(
        string pipelineId,
        IReadOnlyList<IReadOnlyList<string>> waves)
    {
        PipelineId = pipelineId;
        Waves = waves;
        OrderedPassIds = waves.SelectMany(wave => wave).ToList();
    }

    public string PipelineId { get; }

    public IReadOnlyList<IReadOnlyList<string>> Waves { get; }

    public IReadOnlyList<string> OrderedPassIds { get; }
}

public sealed class PipelineReport
{
    public PipelineReport(
        string pipelineId,
        IReadOnlyList<PassResult> results,
        IReadOnlyList<BuilderDiagnostic> diagnostics)
    {
        PipelineId = pipelineId;
        Results = results;
        Diagnostics = diagnostics;
    }

    public string PipelineId { get; }

    public IReadOnlyList<PassResult> Results { get; }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics { get; }

    public bool Succeeded =>
        Results.All(result => result.Status == PassStatus.Succeeded)
        && Diagnostics.All(diagnostic => diagnostic.Severity != DiagnosticSeverity.Error);
}

/// <summary>One executable pipeline pass with declared blackboard access.</summary>
public interface IPass
{
    string Id { get; }

    PassScope Scope { get; }

    IReadOnlySet<string> Reads { get; }

    IReadOnlySet<string> Writes { get; }

    IReadOnlyList<string> DependsOn { get; }

    ValueTask ExecuteAsync(PassContext context, CancellationToken cancellationToken);
}

/// <summary>Convenience pass backed by a delegate.</summary>
public sealed class DelegatePass : IPass
{
    private readonly Func<PassContext, CancellationToken, ValueTask> _execute;

    public DelegatePass(
        string id,
        PassScope scope,
        IEnumerable<string> reads,
        IEnumerable<string> writes,
        IEnumerable<string> dependsOn,
        Func<PassContext, CancellationToken, ValueTask> execute)
    {
        if (string.IsNullOrWhiteSpace(id))
        {
            throw new BuilderException("pipeline.invalid-pass", "pass id must not be empty");
        }
        ArgumentNullException.ThrowIfNull(scope);
        ArgumentNullException.ThrowIfNull(reads);
        ArgumentNullException.ThrowIfNull(writes);
        ArgumentNullException.ThrowIfNull(dependsOn);
        ArgumentNullException.ThrowIfNull(execute);
        Id = id;
        Scope = scope;
        Reads = new HashSet<string>(reads, StringComparer.Ordinal);
        Writes = new HashSet<string>(writes, StringComparer.Ordinal);
        DependsOn = dependsOn.ToList();
        _execute = execute;
    }

    public string Id { get; }

    public PassScope Scope { get; }

    public IReadOnlySet<string> Reads { get; }

    public IReadOnlySet<string> Writes { get; }

    public IReadOnlyList<string> DependsOn { get; }

    public ValueTask ExecuteAsync(PassContext context, CancellationToken cancellationToken) =>
        _execute(context, cancellationToken);
}

/// <summary>Validated pass graph with deterministic parallel waves.</summary>
public sealed class Pipeline
{
    private readonly SortedDictionary<string, IPass> _passes = new(StringComparer.Ordinal);

    private Pipeline(string id)
    {
        Id = id;
    }

    public string Id { get; }

    public IEnumerable<string> PassIds => _passes.Keys;

    public static Pipeline Create(string id, IEnumerable<IPass> passes)
    {
        if (string.IsNullOrWhiteSpace(id))
        {
            throw new BuilderException("pipeline.invalid-id", "pipeline id must not be empty");
        }
        ArgumentNullException.ThrowIfNull(passes);
        Pipeline pipeline = new(id);
        foreach (IPass pass in passes)
        {
            ArgumentNullException.ThrowIfNull(pass);
            if (string.IsNullOrWhiteSpace(pass.Id))
            {
                throw new BuilderException("pipeline.invalid-pass", "pass id must not be empty");
            }
            if (!pipeline._passes.TryAdd(pass.Id, pass))
            {
                throw new BuilderException(
                    "pipeline.duplicate-pass",
                    $"pass '{pass.Id}' is registered more than once");
            }
        }
        return pipeline;
    }

    public PipelinePlan CreatePlan()
    {
        Dictionary<string, List<string>> dependents = BuildGraph(out IReadOnlyList<IReadOnlyList<string>> waves);
        List<IPass> ordered = _passes.Values.ToList();
        for (int left = 0; left < ordered.Count; left++)
        {
            for (int right = left + 1; right < ordered.Count; right++)
            {
                IPass a = ordered[left];
                IPass b = ordered[right];
                if (!a.Scope.Overlaps(b.Scope))
                {
                    continue;
                }
                string? conflict = FindConflictKey(a, b);
                if (conflict is null)
                {
                    continue;
                }
                if (!Reaches(a.Id, b.Id, dependents) && !Reaches(b.Id, a.Id, dependents))
                {
                    throw new BuilderException(
                        "pipeline.unordered-conflict",
                        $"passes '{a.Id}' and '{b.Id}' access '{conflict}' without an ordering path");
                }
            }
        }
        return new PipelinePlan(Id, waves);
    }

    public async Task<PipelineReport> ExecuteAsync(
        Blackboard? blackboard = null,
        CancellationToken cancellationToken = default)
    {
        PipelinePlan plan = CreatePlan();
        Blackboard board = blackboard ?? new Blackboard();
        SortedDictionary<string, PassResult> results = new(StringComparer.Ordinal);
        List<BuilderDiagnostic> diagnostics = [];

        foreach (IReadOnlyList<string> wave in plan.Waves)
        {
            cancellationToken.ThrowIfCancellationRequested();
            List<Task<PassExecution>> tasks = [];
            foreach (string passId in wave)
            {
                IPass pass = _passes[passId];
                bool dependencyFailed = pass.DependsOn.Any(
                    dependency => !results.TryGetValue(dependency, out PassResult? result)
                        || result.Status != PassStatus.Succeeded);
                if (dependencyFailed)
                {
                    PassResult skipped = new(
                        passId,
                        PassStatus.Skipped,
                        "pass.skipped",
                        "dependency did not succeed");
                    tasks.Add(Task.FromResult(new PassExecution(passId, skipped, [])));
                    continue;
                }
                PassBlackboard view = new(board, pass.Scope, pass.Reads, pass.Writes, passId);
                PassContext context = new(passId, pass.Scope, view);
                tasks.Add(RunPassAsync(pass, context, cancellationToken));
            }

            PassExecution[] executions = await Task.WhenAll(tasks).ConfigureAwait(false);
            foreach (PassExecution execution in executions)
            {
                results[execution.PassId] = execution.Result;
                diagnostics.AddRange(execution.Diagnostics);
            }
        }

        return new PipelineReport(Id, results.Values.ToList(), diagnostics);
    }

    private static async Task<PassExecution> RunPassAsync(
        IPass pass,
        PassContext context,
        CancellationToken cancellationToken)
    {
        try
        {
            await pass.ExecuteAsync(context, cancellationToken).ConfigureAwait(false);
            List<BuilderDiagnostic> passDiagnostics = context.Diagnostics.ToList();
            BuilderDiagnostic? error = passDiagnostics.FirstOrDefault(
                diagnostic => diagnostic.Severity == DiagnosticSeverity.Error);
            PassResult result = error is null
                ? new PassResult(pass.Id, PassStatus.Succeeded)
                : new PassResult(pass.Id, PassStatus.Failed, error.Code, error.Message);
            return new PassExecution(pass.Id, result, passDiagnostics);
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            throw;
        }
        catch (BuilderException exception)
        {
            List<BuilderDiagnostic> passDiagnostics = context.Diagnostics.ToList();
            passDiagnostics.Add(exception.ToDiagnostic(pass.Id));
            PassResult result = new(pass.Id, PassStatus.Failed, exception.Code, exception.Message);
            return new PassExecution(pass.Id, result, passDiagnostics);
        }
        catch (Exception exception)
        {
            List<BuilderDiagnostic> passDiagnostics = context.Diagnostics.ToList();
            passDiagnostics.Add(new BuilderDiagnostic(
                "pass.exception",
                DiagnosticSeverity.Error,
                exception.Message,
                pass.Id));
            PassResult result = new(pass.Id, PassStatus.Failed, "pass.exception", exception.Message);
            return new PassExecution(pass.Id, result, passDiagnostics);
        }
    }

    private Dictionary<string, List<string>> BuildGraph(out IReadOnlyList<IReadOnlyList<string>> waves)
    {
        Dictionary<string, List<string>> dependents = new(StringComparer.Ordinal);
        Dictionary<string, int> indegree = new(StringComparer.Ordinal);
        foreach (string id in _passes.Keys)
        {
            dependents[id] = [];
            indegree[id] = 0;
        }
        foreach (IPass pass in _passes.Values)
        {
            HashSet<string> seen = new(StringComparer.Ordinal);
            foreach (string dependency in pass.DependsOn)
            {
                if (!seen.Add(dependency))
                {
                    continue;
                }
                if (!_passes.ContainsKey(dependency))
                {
                    throw new BuilderException(
                        "pipeline.unknown-dependency",
                        $"pass '{pass.Id}' depends on unknown pass '{dependency}'");
                }
                if (string.Equals(dependency, pass.Id, StringComparison.Ordinal))
                {
                    throw new BuilderException("pipeline.cycle", $"pass '{pass.Id}' depends on itself");
                }
                dependents[dependency].Add(pass.Id);
                indegree[pass.Id]++;
            }
        }

        List<IReadOnlyList<string>> waveList = [];
        SortedSet<string> ready = new(StringComparer.Ordinal);
        foreach ((string id, int degree) in indegree)
        {
            if (degree == 0)
            {
                ready.Add(id);
            }
        }
        int processed = 0;
        while (ready.Count > 0)
        {
            List<string> wave = ready.Take(ready.Count).ToList();
            waveList.Add(wave);
            SortedSet<string> next = new(StringComparer.Ordinal);
            foreach (string id in wave)
            {
                processed++;
                foreach (string dependent in dependents[id])
                {
                    indegree[dependent]--;
                    if (indegree[dependent] == 0)
                    {
                        next.Add(dependent);
                    }
                }
            }
            ready = next;
        }
        if (processed != _passes.Count)
        {
            throw new BuilderException("pipeline.cycle", $"pipeline '{Id}' dependency graph contains a cycle");
        }
        waves = waveList;
        return dependents;
    }

    private static string? FindConflictKey(IPass a, IPass b)
    {
        return FirstSorted(a.Writes.Intersect(b.Writes, StringComparer.Ordinal))
            ?? FirstSorted(a.Writes.Intersect(b.Reads, StringComparer.Ordinal))
            ?? FirstSorted(a.Reads.Intersect(b.Writes, StringComparer.Ordinal));
    }

    private static string? FirstSorted(IEnumerable<string> keys)
    {
        return keys.OrderBy(key => key, StringComparer.Ordinal).FirstOrDefault();
    }

    private static bool Reaches(string from, string to, Dictionary<string, List<string>> dependents)
    {
        if (string.Equals(from, to, StringComparison.Ordinal))
        {
            return true;
        }
        HashSet<string> visited = new(StringComparer.Ordinal) { from };
        Stack<string> stack = new();
        stack.Push(from);
        while (stack.Count > 0)
        {
            string current = stack.Pop();
            foreach (string next in dependents[current])
            {
                if (string.Equals(next, to, StringComparison.Ordinal))
                {
                    return true;
                }
                if (visited.Add(next))
                {
                    stack.Push(next);
                }
            }
        }
        return false;
    }

    private sealed record PassExecution(
        string PassId,
        PassResult Result,
        IReadOnlyList<BuilderDiagnostic> Diagnostics);
}
