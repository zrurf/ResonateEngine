namespace Resonate.Builder;

public enum DiagnosticSeverity
{
    Info,
    Warning,
    Error,
}

public sealed record BuilderDiagnostic(
    string Code,
    DiagnosticSeverity Severity,
    string Message,
    string? PassId = null);

public sealed class BuilderException : Exception
{
    public BuilderException(string code, string message)
        : base(message)
    {
        Code = code;
    }

    public BuilderException(string code, string message, Exception innerException)
        : base(message, innerException)
    {
        Code = code;
    }

    public string Code { get; }

    public BuilderDiagnostic ToDiagnostic(string? passId = null) =>
        new(Code, DiagnosticSeverity.Error, Message, passId);
}
