namespace Resonate.Builder;

/// <summary>Canonical resource URI in the form <c>scheme://path</c>.</summary>
public sealed record ResourceUri
{
    private const string Separator = "://";

    private ResourceUri(string scheme, string path)
    {
        Scheme = scheme;
        Path = path;
    }

    public string Scheme { get; }

    public string Path { get; }

    public static ResourceUri Parse(string text)
    {
        if (!TryParse(text, out ResourceUri? uri))
        {
            throw new BuilderException("uri.invalid", $"invalid resource URI '{text}'");
        }
        return uri!;
    }

    public static bool TryParse(string? text, out ResourceUri? uri)
    {
        uri = null;
        if (string.IsNullOrEmpty(text))
        {
            return false;
        }
        int split = text.IndexOf(Separator, StringComparison.Ordinal);
        if (split <= 0 || split + Separator.Length >= text.Length)
        {
            return false;
        }
        string scheme = text[..split].ToLowerInvariant();
        if (!IsValidScheme(scheme))
        {
            return false;
        }
        string path = text[(split + Separator.Length)..];
        if (!IsValidPath(path))
        {
            return false;
        }
        uri = new ResourceUri(scheme, path);
        return true;
    }

    public override string ToString() => $"{Scheme}{Separator}{Path}";

    private static bool IsValidScheme(string scheme)
    {
        if (scheme.Length == 0 || !char.IsAsciiLetterLower(scheme[0]))
        {
            return false;
        }
        for (int index = 1; index < scheme.Length; index++)
        {
            char ch = scheme[index];
            if (!(char.IsAsciiLetterLower(ch) || char.IsAsciiDigit(ch) || ch is '+' or '-' or '.'))
            {
                return false;
            }
        }
        return true;
    }

    private static bool IsValidPath(string path)
    {
        if (path.Length == 0 || path[0] == '/' || path[^1] == '/')
        {
            return false;
        }
        foreach (char ch in path)
        {
            if (char.IsWhiteSpace(ch) || ch is '?' or '#')
            {
                return false;
            }
        }
        foreach (string segment in path.Split('/'))
        {
            if (segment.Length == 0 || segment is "." or "..")
            {
                return false;
            }
        }
        return true;
    }
}

/// <summary>Global alias table layered on top of canonical resource URIs.</summary>
public sealed class UriAliasTable
{
    private readonly Dictionary<string, ResourceUri> _aliases = new(StringComparer.Ordinal);

    public int Count => _aliases.Count;

    public IReadOnlyDictionary<string, ResourceUri> Aliases => _aliases;

    public void RegisterAlias(string alias, ResourceUri target)
    {
        if (string.IsNullOrEmpty(alias) || alias.Any(char.IsWhiteSpace))
        {
            throw new BuilderException("uri.invalid-alias", $"invalid alias '{alias}'");
        }
        if (ResourceUri.TryParse(alias, out _))
        {
            throw new BuilderException(
                "uri.alias-reserved",
                $"alias '{alias}' cannot shadow a resource URI");
        }
        if (!_aliases.TryAdd(alias, target))
        {
            throw new BuilderException("uri.duplicate-alias", $"alias '{alias}' is already registered");
        }
    }

    public bool TryResolve(string reference, out ResourceUri? uri)
    {
        if (ResourceUri.TryParse(reference, out uri))
        {
            return true;
        }
        return _aliases.TryGetValue(reference, out uri);
    }

    public ResourceUri Resolve(string reference)
    {
        if (!TryResolve(reference, out ResourceUri? uri))
        {
            throw new BuilderException("uri.unknown", $"unknown resource alias or URI '{reference}'");
        }
        return uri!;
    }

    public bool RemoveAlias(string alias) => _aliases.Remove(alias);
}
