using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class ThirdPartyTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-third-party-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static void DeleteDirectory(string root)
    {
        try
        {
            if (!Directory.Exists(root))
            {
                return;
            }
            foreach (string file in Directory.EnumerateFiles(root, "*", SearchOption.AllDirectories))
            {
                File.SetAttributes(file, FileAttributes.Normal);
            }
            Directory.Delete(root, recursive: true);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
        }
    }

    private static async Task<ProcessResult> RunGitAsync(string directory, params string[] args)
    {
        return await ProcessRunner.RunAsync(new ProcessRequest("git", args, directory));
    }

    private static async Task<(string Repository, string Commit)> CreateSourceRepositoryAsync()
    {
        string repository = CreateTempDirectory();
        Write(repository, "include/sample.h", "#pragma once\n#define SAMPLE_VERSION 1\n");
        ProcessResult init = await RunGitAsync(repository, "init", "--quiet");
        Assert.True(init.Succeeded, init.StandardError);
        ProcessResult add = await RunGitAsync(repository, "add", ".");
        Assert.True(add.Succeeded, add.StandardError);
        ProcessResult commit = await RunGitAsync(
            repository,
            "-c",
            "user.name=Resonate Tests",
            "-c",
            "user.email=tests@resonate.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "initial");
        Assert.True(commit.Succeeded, commit.StandardError);
        ProcessResult tag = await RunGitAsync(repository, "tag", "v1.2.3");
        Assert.True(tag.Succeeded, tag.StandardError);
        ProcessResult head = await RunGitAsync(repository, "rev-parse", "HEAD");
        Assert.True(head.Succeeded, head.StandardError);
        return (repository, head.StandardOutput.Trim().ToLowerInvariant());
    }

    private static void WriteProject(string root, string gitUri, string? tag = null, string? commit = null)
    {
        string properties = $"git = \"{gitUri}\"\n";
        if (tag is not null)
        {
            properties += $"tag = \"{tag}\"\n";
        }
        if (commit is not null)
        {
            properties += $"commit = \"{commit}\"\n";
        }
        Write(root, "resonate.toml", $"schema = 1\n\n[project]\nname = \"ThirdPartyDemo\"\n\n[third_party.sample]\n{properties}");
    }

    [Fact]
    public async Task FetchPinnedTagCheckoutsIntoIgnoredBuildRootAndReusesCache()
    {
        string repository = CreateTempDirectory();
        string project = CreateTempDirectory();
        try
        {
            (string sourceRepository, string sourceCommit) = await CreateSourceRepositoryAsync();
            try
            {
                string uri = new Uri(sourceRepository).AbsoluteUri;
                WriteProject(project, uri, tag: "v1.2.3");

                ThirdPartyFetchReport first = await ThirdPartyService.FetchAsync(project);
                ThirdPartyFetchResult dependency = Assert.Single(first.Dependencies);
                Assert.Equal("sample", dependency.Name);
                Assert.Equal("v1.2.3", dependency.Tag);
                Assert.Equal(sourceCommit, dependency.ResolvedCommit);
                Assert.False(dependency.Cached);
                Assert.Equal(
                    Path.Combine(Path.GetFullPath(project), ".build", "third_party", "sample", "v1.2.3"),
                    dependency.Directory);
                Assert.True(File.Exists(Path.Combine(dependency.Directory, "include", "sample.h")));
                Assert.True(File.Exists(Path.Combine(dependency.Directory, ".resonate-third-party.json")));
                string index = File.ReadAllText(
                    Path.Combine(Path.GetFullPath(project), ".build", "third_party", "index.json"));
                using (JsonDocument document = JsonDocument.Parse(index))
                {
                    JsonElement entry = document.RootElement.GetProperty("dependencies")[0];
                    Assert.Equal("sample", entry.GetProperty("name").GetString());
                    Assert.Equal(sourceCommit, entry.GetProperty("commit").GetString());
                    Assert.Equal("sample/v1.2.3", entry.GetProperty("directory").GetString());
                }

                ThirdPartyFetchReport second = await ThirdPartyService.FetchAsync(project);
                ThirdPartyFetchResult cached = Assert.Single(second.Dependencies);
                Assert.True(cached.Cached);
                Assert.Equal(sourceCommit, cached.ResolvedCommit);

                ThirdPartyFetchReport forced = await ThirdPartyService.FetchAsync(
                    project,
                    new ThirdPartyFetchOptions(Force: true));
                Assert.False(Assert.Single(forced.Dependencies).Cached);
            }
            finally
            {
                DeleteDirectory(sourceRepository);
            }
        }
        finally
        {
            DeleteDirectory(repository);
            DeleteDirectory(project);
        }
    }

    [Fact]
    public async Task FetchRejectsCommitMismatchAndMissingPin()
    {
        string repository = CreateTempDirectory();
        string project = CreateTempDirectory();
        string invalidProject = CreateTempDirectory();
        try
        {
            (string sourceRepository, _) = await CreateSourceRepositoryAsync();
            try
            {
                string uri = new Uri(sourceRepository).AbsoluteUri;
                WriteProject(project, uri, tag: "v1.2.3", commit: new string('0', 40));
                BuilderException mismatch = await Assert.ThrowsAsync<BuilderException>(
                    () => ThirdPartyService.FetchAsync(project));
                Assert.Equal("third_party.commit-mismatch", mismatch.Code);
                Assert.False(Directory.Exists(Path.Combine(project, ".build", "third_party", "sample", "v1.2.3")));

                Write(invalidProject, "resonate.toml", """
                    schema = 1
                    [project]
                    name = "Invalid"
                    [third_party.sample]
                    git = "https://example.invalid/sample.git"
                    """);
                BuilderException missing = Assert.Throws<BuilderException>(
                    () => ManifestLoader.LoadProject(Path.Combine(invalidProject, "resonate.toml")));
                Assert.Contains("tag", missing.Message, StringComparison.Ordinal);
            }
            finally
            {
                DeleteDirectory(sourceRepository);
            }
        }
        finally
        {
            DeleteDirectory(repository);
            DeleteDirectory(project);
            DeleteDirectory(invalidProject);
        }
    }

    [Fact]
    public async Task FetchPinnedCommitWithoutTagUsesFullCommitDirectory()
    {
        string repository = CreateTempDirectory();
        string project = CreateTempDirectory();
        try
        {
            (string sourceRepository, string sourceCommit) = await CreateSourceRepositoryAsync();
            try
            {
                string uri = new Uri(sourceRepository).AbsoluteUri;
                WriteProject(project, uri, commit: sourceCommit);
                ThirdPartyFetchReport report = await ThirdPartyService.FetchAsync(project);
                ThirdPartyFetchResult dependency = Assert.Single(report.Dependencies);
                Assert.Equal(sourceCommit, dependency.ResolvedCommit);
                Assert.Null(dependency.Tag);
                Assert.Equal(
                    Path.Combine(Path.GetFullPath(project), ".build", "third_party", "sample", sourceCommit),
                    dependency.Directory);
                Assert.True(File.Exists(Path.Combine(dependency.Directory, "include", "sample.h")));
                ThirdPartyFetchReport cached = await ThirdPartyService.FetchAsync(project);
                Assert.True(Assert.Single(cached.Dependencies).Cached);
            }
            finally
            {
                DeleteDirectory(sourceRepository);
            }
        }
        finally
        {
            DeleteDirectory(repository);
            DeleteDirectory(project);
        }
    }

    [Fact]
    public async Task CliDepsFetchReportsStructuredJson()
    {
        string repository = CreateTempDirectory();
        string project = CreateTempDirectory();
        try
        {
            (string sourceRepository, string sourceCommit) = await CreateSourceRepositoryAsync();
            try
            {
                string uri = new Uri(sourceRepository).AbsoluteUri;
                WriteProject(project, uri, tag: "v1.2.3");
                using StringWriter stdout = new();
                using StringWriter stderr = new();
                int exitCode = await BuilderCli.RunAsync(
                    ["deps", "fetch", "--project", project, "--json"],
                    stdout,
                    stderr);
                Assert.Equal(0, exitCode);
                Assert.Equal(string.Empty, stderr.ToString());
                using JsonDocument document = JsonDocument.Parse(stdout.ToString());
                Assert.Equal("deps.fetch", document.RootElement.GetProperty("command").GetString());
                Assert.True(document.RootElement.GetProperty("succeeded").GetBoolean());
                JsonElement dependency = document.RootElement.GetProperty("dependencies")[0];
                Assert.Equal("sample", dependency.GetProperty("name").GetString());
                Assert.Equal(sourceCommit, dependency.GetProperty("resolvedCommit").GetString());
                Assert.False(dependency.GetProperty("cached").GetBoolean());
            }
            finally
            {
                DeleteDirectory(sourceRepository);
            }
        }
        finally
        {
            DeleteDirectory(repository);
            DeleteDirectory(project);
        }
    }
}
