using System.Text;
using System.Text.RegularExpressions;
using Microsoft.Extensions.FileSystemGlobbing;

namespace Resonate.Builder;

/// <summary>
/// Compiled POSIX-style glob for package paths and artifacts. Matching is
/// provided by Microsoft.Extensions.FileSystemGlobbing; patterns containing
/// question-mark wildcards use an equivalent regular expression because the
/// globbing package only supports star wildcards.
/// </summary>
internal sealed class GlobPattern
{
    private readonly Matcher? _matcher;
    private readonly Regex? _questionRegex;

    private GlobPattern(string normalizedPattern)
    {
        if (normalizedPattern.Contains('?'))
        {
            _questionRegex = new Regex(
                QuestionPatternToRegex(normalizedPattern),
                RegexOptions.CultureInvariant);
        }
        else
        {
            _matcher = new Matcher(StringComparison.Ordinal);
            _matcher.AddInclude(normalizedPattern);
        }
    }

    public static GlobPattern Compile(string pattern)
    {
        return new GlobPattern(Normalize(pattern));
    }

    public bool IsMatch(string path)
    {
        string normalizedPath = Normalize(path);
        if (_questionRegex is not null)
        {
            return _questionRegex.IsMatch(normalizedPath);
        }
        return _matcher!.Match(normalizedPath).HasMatches;
    }

    public static void ValidatePattern(string pattern, string file, string location)
    {
        if (string.IsNullOrWhiteSpace(pattern))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-pattern", $"{location}: pattern must not be empty");
        }
        string normalized = pattern.Replace('\\', '/');
        if (normalized.StartsWith('/') || normalized.Contains(':'))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-pattern", $"{location}: pattern '{pattern}' must be relative");
        }
        foreach (string segment in normalized.Split('/'))
        {
            if (segment == "..")
            {
                throw ManifestErrors.Invalid(file, "manifest.invalid-pattern", $"{location}: pattern '{pattern}' must not contain '..'");
            }
        }
    }

    private static string Normalize(string value)
    {
        string normalized = value.Replace('\\', '/');
        while (normalized.StartsWith("./", StringComparison.Ordinal))
        {
            normalized = normalized[2..];
        }
        return normalized.TrimStart('/');
    }

    private static string QuestionPatternToRegex(string pattern)
    {
        string[] segments = pattern.Split('/', StringSplitOptions.RemoveEmptyEntries);
        StringBuilder regex = new("^");
        for (int index = 0; index < segments.Length; index++)
        {
            string segment = segments[index];
            if (segment == "**")
            {
                bool first = index == 0;
                bool last = index == segments.Length - 1;
                if (first && last)
                {
                    regex.Append(".*");
                }
                else if (first)
                {
                    regex.Append("(?:[^/]+/)*");
                }
                else if (last)
                {
                    regex.Append("(?:/[^/]+)*");
                }
                else
                {
                    regex.Append("(?:/[^/]+)*/");
                }
                continue;
            }
            if (index > 0 && segments[index - 1] != "**")
            {
                regex.Append('/');
            }
            string escaped = Regex.Escape(segment)
                .Replace("\\*", "[^/]*", StringComparison.Ordinal)
                .Replace("\\?", "[^/]", StringComparison.Ordinal);
            regex.Append(escaped);
        }
        regex.Append('$');
        return regex.ToString();
    }
}

internal static class ManifestErrors
{
    public static BuilderException Invalid(string file, string code, string message) =>
        new(code, $"{file}: {message}");

    public static BuilderException MissingKey(string file, string code, string key) =>
        new(code, $"{file}: missing required key '{key}'");

    public static BuilderException InvalidType(string file, string code, string key, string expected) =>
        new(code, $"{file}: key '{key}' must be {expected}");
}
