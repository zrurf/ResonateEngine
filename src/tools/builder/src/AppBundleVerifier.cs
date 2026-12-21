using System.Security.Cryptography;
using System.Text.Json;

namespace Resonate.Builder;

public sealed record AppBundleVerification(int FileCount, long TotalBytes);

/// <summary>
/// Reads and verifies an app-local bundle against its integrity manifest.
/// </summary>
public static class AppBundleVerifier
{
    public static AppBundleManifest ReadManifest(string directory)
    {
        if (string.IsNullOrWhiteSpace(directory))
        {
            throw new BuilderException("bundle.invalid-directory", "bundle directory must not be empty");
        }
        string root = Path.GetFullPath(directory);
        if (!Directory.Exists(root))
        {
            throw new BuilderException("bundle.directory-missing", $"bundle directory '{directory}' does not exist");
        }
        string manifestPath = Path.Combine(root, AppBundleStager.ManifestFileName);
        if (!File.Exists(manifestPath))
        {
            throw new BuilderException(
                "bundle.manifest-missing",
                $"bundle manifest '{AppBundleStager.ManifestFileName}' is missing");
        }
        try
        {
            AppBundleManifest? manifest = JsonSerializer.Deserialize<AppBundleManifest>(
                File.ReadAllText(manifestPath),
                AppBundleStager.JsonOptions);
            if (manifest is null)
            {
                throw new BuilderException("bundle.manifest-invalid", "bundle manifest is empty");
            }
            ValidateManifest(manifest);
            return manifest;
        }
        catch (JsonException exception)
        {
            throw new BuilderException(
                "bundle.manifest-invalid",
                $"bundle manifest is not valid JSON: {exception.Message}",
                exception);
        }
    }

    public static AppBundleVerification Verify(string directory)
    {
        string root = Path.GetFullPath(directory);
        AppBundleManifest manifest = ReadManifest(root);
        RuntimePackStager.ValidateBundledRuntime(root, manifest.Rid);
        RequireFile(root, manifest.EntryAssembly, "bundle.entry-missing");
        RequireFile(root, manifest.RuntimeConfig, "bundle.runtimeconfig-missing");

        HashSet<string> listed = new(StringComparer.Ordinal);
        long totalBytes = 0;
        foreach (BundleFile file in manifest.Files)
        {
            if (!IsSafeRelativePath(file.Path))
            {
                throw new BuilderException(
                    "bundle.manifest-invalid",
                    $"manifest contains invalid relative path '{file.Path}'");
            }
            if (!listed.Add(file.Path))
            {
                throw new BuilderException(
                    "bundle.manifest-duplicate",
                    $"manifest lists '{file.Path}' more than once");
            }
            string fullPath = Path.Combine(root, file.Path.Replace('/', Path.DirectorySeparatorChar));
            if (!File.Exists(fullPath))
            {
                throw new BuilderException(
                    "bundle.file-missing",
                    $"bundle file '{file.Path}' is missing");
            }
            FileInfo info = new(fullPath);
            if (info.Length != file.Size)
            {
                throw new BuilderException(
                    "bundle.file-size-mismatch",
                    $"bundle file '{file.Path}' size {info.Length} does not match manifest size {file.Size}");
            }
            string actualHash = HashFile(fullPath);
            if (!string.Equals(actualHash, file.Sha256, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "bundle.file-hash-mismatch",
                    $"bundle file '{file.Path}' hash does not match manifest");
            }
            totalBytes += file.Size;
        }

        foreach (string path in Directory.EnumerateFiles(root, "*", SearchOption.AllDirectories))
        {
            string relative = Path.GetRelativePath(root, path).Replace('\\', '/');
            if (relative == AppBundleStager.ManifestFileName)
            {
                continue;
            }
            if (!listed.Contains(relative))
            {
                throw new BuilderException(
                    "bundle.unexpected-file",
                    $"bundle contains file '{relative}' not listed in the manifest");
            }
        }
        return new AppBundleVerification(manifest.Files.Count, totalBytes);
    }

    private static void ValidateManifest(AppBundleManifest manifest)
    {
        if (manifest.FormatVersion != AppBundleStager.ManifestFormatVersion)
        {
            throw new BuilderException(
                "bundle.manifest-version",
                $"unsupported bundle manifest format version {manifest.FormatVersion}");
        }
        if (string.IsNullOrWhiteSpace(manifest.Rid)
            || string.IsNullOrWhiteSpace(manifest.Tfm)
            || string.IsNullOrWhiteSpace(manifest.EntryAssembly)
            || string.IsNullOrWhiteSpace(manifest.RuntimeConfig)
            || manifest.Files is null)
        {
            throw new BuilderException("bundle.manifest-invalid", "bundle manifest has missing required fields");
        }
    }

    private static void RequireFile(string root, string relative, string code)
    {
        if (!IsSafeRelativePath(relative))
        {
            throw new BuilderException("bundle.manifest-invalid", $"manifest contains invalid relative path '{relative}'");
        }
        string path = Path.Combine(root, relative.Replace('/', Path.DirectorySeparatorChar));
        if (!File.Exists(path))
        {
            throw new BuilderException(code, $"bundle is missing required file '{relative}'");
        }
    }

    private static bool IsSafeRelativePath(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || Path.IsPathRooted(path) || path.Contains('\\', StringComparison.Ordinal))
        {
            return false;
        }
        foreach (string segment in path.Split('/'))
        {
            if (segment.Length == 0 || segment == "." || segment == "..")
            {
                return false;
            }
        }
        return true;
    }

    private static string HashFile(string path)
    {
        using FileStream stream = File.OpenRead(path);
        return Convert.ToHexString(SHA256.HashData(stream)).ToLowerInvariant();
    }
}
