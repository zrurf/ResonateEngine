namespace Resonate.Builder;

/// <summary>Aggregated result of a structured subprocess event stream.</summary>
public sealed record SubprocessRunSummary(
    string? PlanId,
    string? TaskId,
    bool Succeeded,
    int ExitCode,
    long? DurationMs,
    int Completed,
    int? Total,
    IReadOnlyList<BuilderDiagnostic> Diagnostics,
    IReadOnlyList<SubprocessArtifact> Artifacts);

/// <summary>
/// Consumes JSON-line subprocess events, validates stream consistency, and
/// reconstructs diagnostics, artifacts, progress, and final result state.
/// </summary>
public sealed class SubprocessEventAccumulator
{
    private readonly object _gate = new();
    private readonly List<BuilderDiagnostic> _diagnostics = [];
    private readonly List<SubprocessArtifact> _artifacts = [];
    private readonly List<SubprocessEvent> _events = [];
    private string? _planId;
    private string? _taskId;
    private int _lastCurrent;
    private int? _total;
    private bool _hasStarted;
    private bool _hasResult;
    private bool _succeeded;
    private int _exitCode;
    private long? _durationMs;

    public IReadOnlyList<SubprocessEvent> Events
    {
        get
        {
            lock (_gate)
            {
                return _events.ToArray();
            }
        }
    }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics
    {
        get
        {
            lock (_gate)
            {
                return _diagnostics.ToArray();
            }
        }
    }

    public void ConsumeOutputLine(ProcessOutputLine line)
    {
        ArgumentNullException.ThrowIfNull(line);
        if (line.Stream == ProcessStream.StandardOutput)
        {
            ConsumeLine(line.Text);
        }
    }

    public void ConsumeLine(string line)
    {
        if (!SubprocessProtocol.TryParseLine(line, out SubprocessEvent? subprocessEvent, out string? error))
        {
            lock (_gate)
            {
                _diagnostics.Add(new BuilderDiagnostic(
                    "process.protocol-invalid",
                    DiagnosticSeverity.Error,
                    error ?? "invalid subprocess event line"));
            }
            return;
        }
        Consume(subprocessEvent!);
    }

    public void Consume(SubprocessEvent subprocessEvent)
    {
        ArgumentNullException.ThrowIfNull(subprocessEvent);
        string? validation = SubprocessProtocol.Validate(subprocessEvent);
        if (validation is not null)
        {
            AddProtocolDiagnostic(validation);
            return;
        }
        lock (_gate)
        {
            if (subprocessEvent.PlanId is { } planId)
            {
                if (_planId is null)
                {
                    _planId = planId;
                }
                else if (!string.Equals(_planId, planId, StringComparison.Ordinal))
                {
                    _diagnostics.Add(new BuilderDiagnostic(
                        "process.protocol-invalid",
                        DiagnosticSeverity.Error,
                        $"event planId '{planId}' does not match stream planId '{_planId}'"));
                }
            }
            if (subprocessEvent.TaskId is { } taskId)
            {
                if (_taskId is null)
                {
                    _taskId = taskId;
                }
                else if (!string.Equals(_taskId, taskId, StringComparison.Ordinal))
                {
                    _diagnostics.Add(new BuilderDiagnostic(
                        "process.protocol-invalid",
                        DiagnosticSeverity.Error,
                        $"event taskId '{taskId}' does not match stream taskId '{_taskId}'"));
                }
            }
            _events.Add(subprocessEvent);
            switch (subprocessEvent.Type)
            {
                case SubprocessEventType.Started:
                    if (_hasStarted)
                    {
                        _diagnostics.Add(new BuilderDiagnostic(
                            "process.protocol-invalid",
                            DiagnosticSeverity.Error,
                            "event stream contains more than one started event"));
                    }
                    _hasStarted = true;
                    break;
                case SubprocessEventType.Progress:
                    ApplyProgress(subprocessEvent);
                    break;
                case SubprocessEventType.Diagnostic:
                    _diagnostics.Add(subprocessEvent.Diagnostic!);
                    break;
                case SubprocessEventType.Artifact:
                    _artifacts.Add(subprocessEvent.Artifact!);
                    break;
                case SubprocessEventType.Result:
                    ApplyResult(subprocessEvent);
                    break;
            }
        }
    }

    public bool TryBuildSummary(out SubprocessRunSummary? summary, out BuilderDiagnostic? error)
    {
        lock (_gate)
        {
            if (!_hasResult)
            {
                summary = null;
                error = new BuilderDiagnostic(
                    "process.result-missing",
                    DiagnosticSeverity.Error,
                    "subprocess event stream did not include a result event");
                return false;
            }
            summary = new SubprocessRunSummary(
                _planId,
                _taskId,
                _succeeded,
                _exitCode,
                _durationMs,
                _lastCurrent,
                _total,
                _diagnostics.ToArray(),
                _artifacts.ToArray());
            error = null;
            return true;
        }
    }

    public SubprocessRunSummary BuildSummary()
    {
        if (!TryBuildSummary(out SubprocessRunSummary? summary, out BuilderDiagnostic? error))
        {
            throw new BuilderException(
                error!.Code,
                error.Message);
        }
        return summary!;
    }

    /// <summary>
    /// Publish the aggregated result under standard blackboard keys prefixed by
    /// <paramref name="prefix"/> (for example <c>subprocess.</c>).
    /// </summary>
    public void PublishToBlackboard(Blackboard board, string prefix = "subprocess.")
    {
        ArgumentNullException.ThrowIfNull(board);
        if (string.IsNullOrWhiteSpace(prefix))
        {
            throw new BuilderException("blackboard.invalid-key", "blackboard key prefix must not be empty");
        }
        SubprocessRunSummary summary = BuildSummary();
        board.SetGlobal($"{prefix}planId", summary.PlanId);
        board.SetGlobal($"{prefix}taskId", summary.TaskId);
        board.SetGlobal($"{prefix}succeeded", summary.Succeeded);
        board.SetGlobal($"{prefix}exitCode", summary.ExitCode);
        board.SetGlobal($"{prefix}durationMs", summary.DurationMs);
        board.SetGlobal($"{prefix}completed", summary.Completed);
        board.SetGlobal($"{prefix}total", summary.Total);
        board.SetGlobal($"{prefix}diagnostics", summary.Diagnostics);
        board.SetGlobal($"{prefix}artifacts", summary.Artifacts);
    }

    private void AddProtocolDiagnostic(string message)
    {
        lock (_gate)
        {
            _diagnostics.Add(new BuilderDiagnostic(
                "process.protocol-invalid",
                DiagnosticSeverity.Error,
                message));
        }
    }

    private void ApplyProgress(SubprocessEvent subprocessEvent)
    {
        if (subprocessEvent.Current is not { } current || subprocessEvent.Total is not { } total)
        {
            return;
        }
        if (_total is { } existingTotal && existingTotal != total)
        {
            _diagnostics.Add(new BuilderDiagnostic(
                "process.protocol-invalid",
                DiagnosticSeverity.Error,
                $"progress total changed from {existingTotal} to {total}"));
        }
        if (current < _lastCurrent)
        {
            _diagnostics.Add(new BuilderDiagnostic(
                "process.protocol-invalid",
                DiagnosticSeverity.Error,
                $"progress current regressed from {_lastCurrent} to {current}"));
        }
        _total = total;
        _lastCurrent = Math.Max(_lastCurrent, current);
    }

    private void ApplyResult(SubprocessEvent subprocessEvent)
    {
        if (_hasResult)
        {
            _diagnostics.Add(new BuilderDiagnostic(
                "process.protocol-invalid",
                DiagnosticSeverity.Error,
                "event stream contains more than one result event"));
            return;
        }
        _hasResult = true;
        _succeeded = subprocessEvent.Succeeded!.Value;
        _exitCode = subprocessEvent.ExitCode!.Value;
        _durationMs = subprocessEvent.DurationMs;
    }
}
