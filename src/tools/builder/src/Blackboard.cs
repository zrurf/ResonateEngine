namespace Resonate.Builder;

/// <summary>Pass scope; global overlaps every package scope.</summary>
public sealed record PassScope
{
    private PassScope(bool isGlobal, string name)
    {
        IsGlobal = isGlobal;
        Name = name;
    }

    public bool IsGlobal { get; }

    public string Name { get; }

    public static PassScope Global { get; } = new(true, string.Empty);

    public static PassScope Package(string name)
    {
        if (string.IsNullOrWhiteSpace(name))
        {
            throw new BuilderException("scope.invalid", "package scope name must not be empty");
        }
        return new PassScope(false, name);
    }

    public bool Overlaps(PassScope other)
    {
        ArgumentNullException.ThrowIfNull(other);
        return IsGlobal || other.IsGlobal || string.Equals(Name, other.Name, StringComparison.Ordinal);
    }

    public override string ToString() => IsGlobal ? "global" : $"package:{Name}";
}

/// <summary>Task-scoped key/value store with isolated package scopes.</summary>
public sealed class Blackboard
{
    private readonly object _gate = new();
    private readonly Dictionary<(string Scope, string Key), object?> _values = new();

    public static Blackboard FromConfig(ConfigMap config)
    {
        ArgumentNullException.ThrowIfNull(config);
        Blackboard board = new();
        foreach (string key in config.Keys)
        {
            board.SetGlobal(key, config.GetString(key));
        }
        return board;
    }

    public void SetGlobal(string key, object? value)
    {
        if (string.IsNullOrEmpty(key))
        {
            throw new BuilderException("blackboard.invalid-key", "blackboard key must not be empty");
        }
        lock (_gate)
        {
            if (!_values.TryAdd((string.Empty, key), value))
            {
                throw new BuilderException("blackboard.duplicate-key", $"global key '{key}' is already set");
            }
        }
    }

    public bool TryGetGlobal<T>(string key, out T? value)
    {
        lock (_gate)
        {
            if (_values.TryGetValue((string.Empty, key), out object? found))
            {
                if (found is T typed)
                {
                    value = typed;
                    return true;
                }
                if (found is null)
                {
                    value = default;
                    return true;
                }
                throw new BuilderException(
                    "blackboard.type-mismatch",
                    $"global key '{key}' has unexpected type {found.GetType().Name}");
            }
        }
        value = default;
        return false;
    }

    public bool TryGetScoped<T>(PassScope scope, string key, out T? value)
    {
        ArgumentNullException.ThrowIfNull(scope);
        if (!TryGet(scope, key, out object? found))
        {
            value = default;
            return false;
        }
        if (found is T typed)
        {
            value = typed;
            return true;
        }
        if (found is null)
        {
            value = default;
            return true;
        }
        throw new BuilderException(
            "blackboard.type-mismatch",
            $"key '{key}' has unexpected type {found.GetType().Name}");
    }

    public IReadOnlyDictionary<string, object?> SnapshotGlobal()
    {
        lock (_gate)
        {
            SortedDictionary<string, object?> snapshot = new(StringComparer.Ordinal);
            foreach (((string scope, string key), object? value) in _values)
            {
                if (scope.Length == 0)
                {
                    snapshot[key] = value;
                }
            }
            return snapshot;
        }
    }

    internal bool TryGet(PassScope scope, string key, out object? value)
    {
        string scopeKey = scope.IsGlobal ? string.Empty : scope.Name;
        lock (_gate)
        {
            if (_values.TryGetValue((scopeKey, key), out value))
            {
                return true;
            }
            if (!scope.IsGlobal && _values.TryGetValue((string.Empty, key), out value))
            {
                return true;
            }
        }
        value = null;
        return false;
    }

    internal void Set(PassScope scope, string key, object? value)
    {
        string scopeKey = scope.IsGlobal ? string.Empty : scope.Name;
        lock (_gate)
        {
            _values[(scopeKey, key)] = value;
        }
    }
}

/// <summary>Pass-local view enforcing declared reads and writes.</summary>
public sealed class PassBlackboard
{
    private readonly Blackboard _board;
    private readonly PassScope _scope;
    private readonly IReadOnlySet<string> _reads;
    private readonly IReadOnlySet<string> _writes;
    private readonly string _passId;

    internal PassBlackboard(
        Blackboard board,
        PassScope scope,
        IReadOnlySet<string> reads,
        IReadOnlySet<string> writes,
        string passId)
    {
        _board = board;
        _scope = scope;
        _reads = reads;
        _writes = writes;
        _passId = passId;
    }

    public T Get<T>(string key)
    {
        EnsureReadable(key);
        if (!_board.TryGet(_scope, key, out object? value))
        {
            throw new BuilderException(
                "blackboard.missing-key",
                $"pass '{_passId}' read missing key '{key}'");
        }
        return Convert<T>(key, value);
    }

    public bool TryGet<T>(string key, out T? value)
    {
        EnsureReadable(key);
        if (!_board.TryGet(_scope, key, out object? found))
        {
            value = default;
            return false;
        }
        value = Convert<T>(key, found);
        return true;
    }

    public void Set<T>(string key, T value)
    {
        if (!_writes.Contains(key))
        {
            throw new BuilderException(
                "blackboard.undeclared-write",
                $"pass '{_passId}' writes undeclared key '{key}'");
        }
        _board.Set(_scope, key, value);
    }

    private void EnsureReadable(string key)
    {
        if (!_reads.Contains(key) && !_writes.Contains(key))
        {
            throw new BuilderException(
                "blackboard.undeclared-read",
                $"pass '{_passId}' reads undeclared key '{key}'");
        }
    }

    private T Convert<T>(string key, object? value)
    {
        if (value is T typed)
        {
            return typed;
        }
        if (value is null)
        {
            return default!;
        }
        throw new BuilderException(
            "blackboard.type-mismatch",
            $"key '{key}' has type {value.GetType().Name}, expected {typeof(T).Name}");
    }
}

/// <summary>Execution context passed to one pass.</summary>
public sealed class PassContext
{
    private readonly List<BuilderDiagnostic> _diagnostics = [];

    internal PassContext(string passId, PassScope scope, PassBlackboard blackboard)
    {
        PassId = passId;
        Scope = scope;
        Blackboard = blackboard;
    }

    public string PassId { get; }

    public PassScope Scope { get; }

    public PassBlackboard Blackboard { get; }

    public IReadOnlyList<BuilderDiagnostic> Diagnostics => _diagnostics;

    public void ReportDiagnostic(string code, DiagnosticSeverity severity, string message)
    {
        _diagnostics.Add(new BuilderDiagnostic(code, severity, message, PassId));
    }
}
