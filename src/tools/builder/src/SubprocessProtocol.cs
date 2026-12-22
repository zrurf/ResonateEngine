using System.Text.Json;
using System.Text.Json.Serialization;

namespace Resonate.Builder;

/// <summary>Kinds of JSON-line events emitted by Builder subprocesses.</summary>
public enum SubprocessEventType
{
    Started,
    Progress,
    Diagnostic,
    Artifact,
    Result,
}

/// <summary>Artifact descriptor carried by an artifact event.</summary>
public sealed record SubprocessArtifact(
    string Uri,
    string? RelativePath = null,
    long? Size = null,
    string? Sha256 = null,
    string? ContentBlake3 = null,
    string? KindId = null,
    string? FormatId = null,
    int? FormatVersion = null);

/// <summary>One structured JSON-line event exchanged with a Builder subprocess.</summary>
public sealed record SubprocessEvent
{
    public int Protocol { get; init; } = SubprocessProtocol.Version;
    public SubprocessEventType Type { get; init; }
    public string? PlanId { get; init; }
    public string? TaskId { get; init; }
    public string? Message { get; init; }
    public int? Current { get; init; }
    public int? Total { get; init; }
    public BuilderDiagnostic? Diagnostic { get; init; }
    public SubprocessArtifact? Artifact { get; init; }
    public bool? Succeeded { get; init; }
    public int? ExitCode { get; init; }
    public long? DurationMs { get; init; }

    public static SubprocessEvent Started(
        string? planId = null,
        string? taskId = null,
        string? message = null) => new()
    {
        Type = SubprocessEventType.Started,
        PlanId = planId,
        TaskId = taskId,
        Message = message,
    };

    public static SubprocessEvent Progress(
        int current,
        int total,
        string? message = null,
        string? planId = null,
        string? taskId = null) => new()
    {
        Type = SubprocessEventType.Progress,
        PlanId = planId,
        TaskId = taskId,
        Message = message,
        Current = current,
        Total = total,
    };

    public static SubprocessEvent FromDiagnostic(
        BuilderDiagnostic diagnostic,
        string? planId = null,
        string? taskId = null) => new()
    {
        Type = SubprocessEventType.Diagnostic,
        PlanId = planId,
        TaskId = taskId,
        Diagnostic = diagnostic,
    };

    public static SubprocessEvent FromArtifact(
        SubprocessArtifact artifact,
        string? planId = null,
        string? taskId = null) => new()
    {
        Type = SubprocessEventType.Artifact,
        PlanId = planId,
        TaskId = taskId,
        Artifact = artifact,
    };

    public static SubprocessEvent Completed(
        bool succeeded,
        int exitCode,
        long? durationMs = null,
        string? planId = null,
        string? taskId = null,
        string? message = null) => new()
    {
        Type = SubprocessEventType.Result,
        PlanId = planId,
        TaskId = taskId,
        Message = message,
        Succeeded = succeeded,
        ExitCode = exitCode,
        DurationMs = durationMs,
    };
}

/// <summary>
/// Versioned JSON-lines protocol for Builder subprocess stdout/stderr events.
/// Version 1 is a single-line JSON object per event with camelCase fields and
/// snake_case enum values.
/// </summary>
public static class SubprocessProtocol
{
    public const int Version = 1;

    private static readonly JsonSerializerOptions WriteOptions = CreateOptions(indented: false);
    private static readonly JsonSerializerOptions ReadOptions = CreateOptions(indented: false);

    public static string Serialize(SubprocessEvent subprocessEvent)
    {
        ArgumentNullException.ThrowIfNull(subprocessEvent);
        string? error = Validate(subprocessEvent);
        if (error is not null)
        {
            throw new BuilderException("process.protocol-invalid", error);
        }
        return JsonSerializer.Serialize(subprocessEvent, WriteOptions);
    }

    public static bool TryParseLine(string line, out SubprocessEvent? subprocessEvent, out string? error)
    {
        subprocessEvent = null;
        error = null;
        if (string.IsNullOrWhiteSpace(line))
        {
            error = "event line must not be empty";
            return false;
        }
        try
        {
            using JsonDocument document = JsonDocument.Parse(line);
            if (document.RootElement.ValueKind != JsonValueKind.Object)
            {
                error = "event line must be a JSON object";
                return false;
            }
            if (!document.RootElement.TryGetProperty("protocol", out _))
            {
                error = "event line is missing 'protocol'";
                return false;
            }
            if (!document.RootElement.TryGetProperty("type", out JsonElement typeElement)
                || typeElement.ValueKind != JsonValueKind.String)
            {
                error = "event line is missing string 'type'";
                return false;
            }
            SubprocessEvent? parsed = JsonSerializer.Deserialize<SubprocessEvent>(line, ReadOptions);
            if (parsed is null)
            {
                error = "event line decoded to null";
                return false;
            }
            string? validation = Validate(parsed);
            if (validation is not null)
            {
                error = validation;
                return false;
            }
            subprocessEvent = parsed;
            return true;
        }
        catch (JsonException exception)
        {
            error = exception.Message;
            return false;
        }
    }

    public static SubprocessEvent ParseLine(string line)
    {
        if (!TryParseLine(line, out SubprocessEvent? subprocessEvent, out string? error))
        {
            throw new BuilderException(
                "process.protocol-invalid",
                error ?? $"invalid subprocess event line '{line}'");
        }
        return subprocessEvent!;
    }

    public static IReadOnlyList<SubprocessEvent> ParseLines(
        IEnumerable<string> lines,
        IList<BuilderDiagnostic>? diagnostics = null)
    {
        ArgumentNullException.ThrowIfNull(lines);
        List<SubprocessEvent> events = [];
        int lineNumber = 0;
        foreach (string line in lines)
        {
            lineNumber++;
            if (string.IsNullOrWhiteSpace(line))
            {
                diagnostics?.Add(new BuilderDiagnostic(
                    "process.protocol-invalid",
                    DiagnosticSeverity.Error,
                    $"line {lineNumber}: event line must not be empty"));
                continue;
            }
            if (TryParseLine(line, out SubprocessEvent? subprocessEvent, out string? error))
            {
                events.Add(subprocessEvent!);
            }
            else
            {
                diagnostics?.Add(new BuilderDiagnostic(
                    "process.protocol-invalid",
                    DiagnosticSeverity.Error,
                    $"line {lineNumber}: {error}"));
            }
        }
        return events;
    }

    public static string? Validate(SubprocessEvent? subprocessEvent)
    {
        if (subprocessEvent is null)
        {
            return "event must not be null";
        }
        if (subprocessEvent.Protocol != Version)
        {
            return $"unsupported subprocess protocol version {subprocessEvent.Protocol}; expected {Version}";
        }
        if (!Enum.IsDefined(subprocessEvent.Type))
        {
            return $"unknown subprocess event type {subprocessEvent.Type}";
        }
        if (subprocessEvent.PlanId is { Length: > 0 } planId && string.IsNullOrWhiteSpace(planId))
        {
            return "planId must not be whitespace";
        }
        if (subprocessEvent.TaskId is { Length: > 0 } taskId && string.IsNullOrWhiteSpace(taskId))
        {
            return "taskId must not be whitespace";
        }
        switch (subprocessEvent.Type)
        {
            case SubprocessEventType.Started:
                return null;
            case SubprocessEventType.Progress:
                return ValidateProgress(subprocessEvent);
            case SubprocessEventType.Diagnostic:
                return ValidateDiagnostic(subprocessEvent.Diagnostic);
            case SubprocessEventType.Artifact:
                return ValidateArtifact(subprocessEvent.Artifact);
            case SubprocessEventType.Result:
                if (!subprocessEvent.Succeeded.HasValue)
                {
                    return "result event requires 'succeeded'";
                }
                if (!subprocessEvent.ExitCode.HasValue)
                {
                    return "result event requires 'exitCode'";
                }
                if (subprocessEvent.DurationMs is < 0)
                {
                    return "durationMs must not be negative";
                }
                return null;
            default:
                return $"unknown subprocess event type {subprocessEvent.Type}";
        }
    }

    private static string? ValidateProgress(SubprocessEvent subprocessEvent)
    {
        bool hasCurrent = subprocessEvent.Current.HasValue;
        bool hasTotal = subprocessEvent.Total.HasValue;
        if (hasCurrent != hasTotal)
        {
            return "progress event requires both 'current' and 'total'";
        }
        if (hasCurrent)
        {
            int current = subprocessEvent.Current!.Value;
            int total = subprocessEvent.Total!.Value;
            if (current < 0)
            {
                return "progress 'current' must not be negative";
            }
            if (total <= 0)
            {
                return "progress 'total' must be greater than zero";
            }
            if (current > total)
            {
                return "progress 'current' must not exceed 'total'";
            }
        }
        if (!hasCurrent && string.IsNullOrWhiteSpace(subprocessEvent.Message))
        {
            return "progress event requires message or current/total";
        }
        return null;
    }

    private static string? ValidateDiagnostic(BuilderDiagnostic? diagnostic)
    {
        if (diagnostic is null)
        {
            return "diagnostic event requires a diagnostic payload";
        }
        if (string.IsNullOrWhiteSpace(diagnostic.Code))
        {
            return "diagnostic code must not be empty";
        }
        if (string.IsNullOrWhiteSpace(diagnostic.Message))
        {
            return "diagnostic message must not be empty";
        }
        if (!Enum.IsDefined(diagnostic.Severity))
        {
            return $"unknown diagnostic severity {diagnostic.Severity}";
        }
        return null;
    }

    private static string? ValidateArtifact(SubprocessArtifact? artifact)
    {
        if (artifact is null)
        {
            return "artifact event requires an artifact payload";
        }
        if (!ResourceUri.TryParse(artifact.Uri, out _))
        {
            return $"artifact URI '{artifact.Uri}' is not a valid resource URI";
        }
        if (artifact.Size is < 0)
        {
            return "artifact size must not be negative";
        }
        if (artifact.RelativePath is { } relativePath)
        {
            if (string.IsNullOrWhiteSpace(relativePath)
                || Path.IsPathRooted(relativePath)
                || relativePath.Split('/', '\\').Any(segment => segment == ".."))
            {
                return $"artifact relative path '{relativePath}' must stay inside the artifact root";
            }
        }
        if (artifact.Sha256 is { } sha256)
        {
            if (sha256.Length != 64 || !sha256.All(Uri.IsHexDigit))
            {
                return "artifact sha256 must be 64 hexadecimal characters";
            }
        }
        if (artifact.ContentBlake3 is { } contentBlake3)
        {
            if (contentBlake3.Length != 64 || !contentBlake3.All(Uri.IsHexDigit))
            {
                return "artifact contentBlake3 must be 64 hexadecimal characters";
            }
        }
        if (artifact.KindId is { } kindId && string.IsNullOrWhiteSpace(kindId))
        {
            return "artifact kindId must not be empty";
        }
        if (artifact.FormatId is { } formatId && string.IsNullOrWhiteSpace(formatId))
        {
            return "artifact formatId must not be empty";
        }
        if (artifact.FormatVersion is <= 0)
        {
            return "artifact formatVersion must be greater than zero";
        }
        return null;
    }

    private static JsonSerializerOptions CreateOptions(bool indented)
    {
        JsonSerializerOptions options = new()
        {
            PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
            WriteIndented = indented,
            DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
            PropertyNameCaseInsensitive = true,
        };
        options.Converters.Add(new JsonStringEnumConverter(JsonNamingPolicy.SnakeCaseLower));
        return options;
    }
}
