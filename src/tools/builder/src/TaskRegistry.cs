namespace Resonate.Builder;

/// <summary>Global task registry with task:// URIs, aliases, and dependency planning.</summary>
public sealed class TaskRegistry
{
    private readonly SortedDictionary<string, BuilderTask> _tasks = new(StringComparer.Ordinal);

    public UriAliasTable Aliases { get; } = new();

    public IEnumerable<ResourceUri> TaskUris => _tasks.Values.Select(task => task.Uri);

    public void Register(BuilderTask task)
    {
        ArgumentNullException.ThrowIfNull(task);
        string key = task.Uri.ToString();
        if (!_tasks.TryAdd(key, task))
        {
            throw new BuilderException("task.duplicate", $"task '{task.Uri}' is already registered");
        }
    }

    public void RegisterAlias(string alias, ResourceUri taskUri)
    {
        ArgumentNullException.ThrowIfNull(taskUri);
        if (!string.Equals(taskUri.Scheme, "task", StringComparison.Ordinal))
        {
            throw new BuilderException(
                "task.alias-target",
                $"alias target must be a task:// URI, got '{taskUri}'");
        }
        if (!_tasks.ContainsKey(taskUri.ToString()))
        {
            throw new BuilderException(
                "task.alias-target",
                $"alias target task '{taskUri}' is not registered");
        }
        Aliases.RegisterAlias(alias, taskUri);
    }

    public ResourceUri ResolveTaskUri(string reference)
    {
        if (string.IsNullOrWhiteSpace(reference))
        {
            throw new BuilderException("task.unknown", "task reference must not be empty");
        }
        if (!Aliases.TryResolve(reference, out ResourceUri? resolved) || resolved is null)
        {
            throw new BuilderException(
                "task.unknown",
                $"unknown task reference '{reference}'");
        }
        ResourceUri uri = resolved;
        if (!string.Equals(uri.Scheme, "task", StringComparison.Ordinal))
        {
            throw new BuilderException(
                "task.invalid-uri",
                $"task reference '{reference}' resolved to non-task URI '{uri}'");
        }
        if (!_tasks.ContainsKey(uri.ToString()))
        {
            throw new BuilderException("task.unknown", $"task '{uri}' is not registered");
        }
        return uri;
    }

    public BuilderTask Get(ResourceUri uri)
    {
        ArgumentNullException.ThrowIfNull(uri);
        if (!_tasks.TryGetValue(uri.ToString(), out BuilderTask? task))
        {
            throw new BuilderException("task.unknown", $"task '{uri}' is not registered");
        }
        return task;
    }

    public TaskPlan CreatePlan()
    {
        SortedSet<string> all = new(_tasks.Keys, StringComparer.Ordinal);
        return BuildPlan(all);
    }

    public TaskPlan CreatePlan(IEnumerable<string> roots)
    {
        ArgumentNullException.ThrowIfNull(roots);
        SortedSet<string> included = new(StringComparer.Ordinal);
        Stack<string> pending = new();
        List<string> rootKeys = [];
        foreach (string reference in roots)
        {
            ResourceUri uri = ResolveTaskUri(reference);
            rootKeys.Add(uri.ToString());
        }
        foreach (string key in rootKeys)
        {
            pending.Push(key);
        }
        while (pending.Count > 0)
        {
            string key = pending.Pop();
            if (!included.Add(key))
            {
                continue;
            }
            BuilderTask task = _tasks[key];
            foreach (ResourceUri dependency in task.DependsOn)
            {
                string dependencyKey = dependency.ToString();
                if (!_tasks.ContainsKey(dependencyKey))
                {
                    throw new BuilderException(
                        "task.unknown-dependency",
                        $"task '{task.Uri}' depends on unknown task '{dependency}'");
                }
                pending.Push(dependencyKey);
            }
        }
        return BuildPlan(included);
    }

    public Task<TaskExecutionReport> ExecuteAsync(
        string taskReference,
        ConfigMap? config = null,
        CancellationToken cancellationToken = default)
    {
        ResourceUri uri = ResolveTaskUri(taskReference);
        TaskPlan plan = CreatePlan([uri.ToString()]);
        return ExecutePlanAsync(plan, config, cancellationToken);
    }

    public Task<TaskExecutionReport> ExecuteAllAsync(
        ConfigMap? config = null,
        CancellationToken cancellationToken = default)
    {
        return ExecutePlanAsync(CreatePlan(), config, cancellationToken);
    }

    public async Task<TaskExecutionReport> ExecutePlanAsync(
        TaskPlan plan,
        ConfigMap? config = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        SortedDictionary<string, TaskExecutionResult> results = new(StringComparer.Ordinal);
        foreach (IReadOnlyList<ResourceUri> wave in plan.Waves)
        {
            cancellationToken.ThrowIfCancellationRequested();
            List<Task<TaskExecutionResult>> executions = [];
            List<(ResourceUri Uri, TaskExecutionResult Result)> skipped = [];
            foreach (ResourceUri uri in wave)
            {
                BuilderTask task = Get(uri);
                bool dependenciesSucceeded = task.DependsOn.All(dependency =>
                    results.TryGetValue(dependency.ToString(), out TaskExecutionResult? result)
                    && result.Status == TaskStatus.Succeeded);
                if (!dependenciesSucceeded)
                {
                    skipped.Add((
                        uri,
                        new TaskExecutionResult(
                            uri,
                            TaskStatus.Skipped,
                            ErrorCode: "task.dependency-skipped",
                            ErrorMessage: "a dependency task did not succeed")));
                    continue;
                }
                ConfigMap taskConfig = config ?? new ConfigMap();
                if (task.ConfigSchema is not null)
                {
                    taskConfig = task.ConfigSchema.ApplyDefaults(taskConfig);
                    IReadOnlyList<BuilderDiagnostic> schemaDiagnostics =
                        task.ConfigSchema.Validate(taskConfig);
                    List<BuilderDiagnostic> errors = schemaDiagnostics
                        .Where(diagnostic => diagnostic.Severity == DiagnosticSeverity.Error)
                        .ToList();
                    if (errors.Count > 0)
                    {
                        executions.Add(Task.FromResult(new TaskExecutionResult(
                            uri,
                            TaskStatus.Failed,
                            ErrorCode: "config.schema-invalid",
                            ErrorMessage: string.Join("; ", errors.Select(diagnostic => diagnostic.Message)))));
                        continue;
                    }
                }
                Blackboard board = Blackboard.FromConfig(taskConfig);
                executions.Add(RunTaskAsync(task, board, cancellationToken));
            }
            foreach ((ResourceUri uri, TaskExecutionResult result) in skipped)
            {
                results[uri.ToString()] = result;
            }
            TaskExecutionResult[] completed = await Task.WhenAll(executions).ConfigureAwait(false);
            foreach (TaskExecutionResult result in completed)
            {
                results[result.TaskUri.ToString()] = result;
            }
        }

        List<TaskExecutionResult> ordered = plan.OrderedTasks
            .Select(uri => results[uri.ToString()])
            .ToList();
        List<BuilderDiagnostic> diagnostics = [];
        foreach (TaskExecutionResult result in ordered)
        {
            if (result.Report is not null)
            {
                diagnostics.AddRange(result.Report.Diagnostics);
            }
            if (result.Status == TaskStatus.Skipped)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    result.ErrorCode ?? "task.skipped",
                    DiagnosticSeverity.Warning,
                    result.ErrorMessage ?? $"task '{result.TaskUri}' was skipped",
                    result.Report?.PipelineId));
            }
            else if (result.Status == TaskStatus.Failed && result.Report is null)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    result.ErrorCode ?? "task.failed",
                    DiagnosticSeverity.Error,
                    result.ErrorMessage ?? $"task '{result.TaskUri}' failed",
                    result.TaskUri.ToString()));
            }
        }
        return new TaskExecutionReport(plan, ordered, diagnostics);
    }

    private TaskPlan BuildPlan(SortedSet<string> included)
    {
        Dictionary<string, List<string>> dependents = new(StringComparer.Ordinal);
        Dictionary<string, int> indegree = new(StringComparer.Ordinal);
        foreach (string key in included)
        {
            dependents[key] = [];
            indegree[key] = 0;
        }
        foreach (string key in included)
        {
            BuilderTask task = _tasks[key];
            HashSet<string> seen = new(StringComparer.Ordinal);
            foreach (ResourceUri dependency in task.DependsOn)
            {
                string dependencyKey = dependency.ToString();
                if (!seen.Add(dependencyKey))
                {
                    continue;
                }
                if (!_tasks.ContainsKey(dependencyKey))
                {
                    throw new BuilderException(
                        "task.unknown-dependency",
                        $"task '{task.Uri}' depends on unknown task '{dependency}'");
                }
                if (string.Equals(dependencyKey, key, StringComparison.Ordinal))
                {
                    throw new BuilderException("task.cycle", $"task '{task.Uri}' depends on itself");
                }
                if (!included.Contains(dependencyKey))
                {
                    continue;
                }
                dependents[dependencyKey].Add(key);
                indegree[key]++;
            }
        }

        List<IReadOnlyList<ResourceUri>> waves = [];
        SortedSet<string> ready = new(StringComparer.Ordinal);
        foreach ((string key, int degree) in indegree)
        {
            if (degree == 0)
            {
                ready.Add(key);
            }
        }
        int processed = 0;
        while (ready.Count > 0)
        {
            List<string> wave = ready.Take(ready.Count).ToList();
            waves.Add(wave.Select(key => _tasks[key].Uri).ToList());
            SortedSet<string> next = new(StringComparer.Ordinal);
            foreach (string key in wave)
            {
                processed++;
                foreach (string dependent in dependents[key])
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
        if (processed != included.Count)
        {
            throw new BuilderException("task.cycle", "task dependency graph contains a cycle");
        }
        return new TaskPlan(waves);
    }

    private static async Task<TaskExecutionResult> RunTaskAsync(
        BuilderTask task,
        Blackboard board,
        CancellationToken cancellationToken)
    {
        try
        {
            PipelineReport report = await task.Pipeline
                .ExecuteAsync(board, cancellationToken)
                .ConfigureAwait(false);
            IReadOnlyDictionary<string, object?> outputs = board.SnapshotGlobal();
            if (report.Succeeded)
            {
                return new TaskExecutionResult(
                    task.Uri,
                    TaskStatus.Succeeded,
                    report,
                    Outputs: outputs);
            }
            PassResult? failed = report.Results.FirstOrDefault(
                result => result.Status == PassStatus.Failed);
            return new TaskExecutionResult(
                task.Uri,
                TaskStatus.Failed,
                report,
                failed?.ErrorCode ?? "task.failed",
                failed?.ErrorMessage ?? $"task '{task.Uri}' pipeline failed",
                outputs);
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            throw;
        }
        catch (BuilderException exception)
        {
            return new TaskExecutionResult(
                task.Uri,
                TaskStatus.Failed,
                null,
                exception.Code,
                exception.Message);
        }
        catch (Exception exception)
        {
            return new TaskExecutionResult(
                task.Uri,
                TaskStatus.Failed,
                null,
                "task.exception",
                exception.Message);
        }
    }
}
