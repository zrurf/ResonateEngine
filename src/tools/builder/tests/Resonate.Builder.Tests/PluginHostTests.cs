using Xunit;

namespace Resonate.Builder.Tests;

public class PluginHostTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-plugin-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static string EscapeXml(string value) =>
        value.Replace("&", "&amp;").Replace("<", "&lt;").Replace(">", "&gt;");

    [Fact]
    public void PluginApiCompatibilityRequiresMatchingMajorMinorAndSupportedPatch()
    {
        Assert.True(BuilderPluginApi.IsCompatible(BuilderPluginApi.Version));
        Assert.True(BuilderPluginApi.IsCompatible("0.1"));
        Assert.False(BuilderPluginApi.IsCompatible("0.2.0"));
        Assert.False(BuilderPluginApi.IsCompatible("1.0.0"));
        Assert.False(BuilderPluginApi.IsCompatible("0.1.99"));
        Assert.False(BuilderPluginApi.IsCompatible("not-a-version"));
    }

    [Fact]
    public async Task PluginHostCompilesLoadsCachesPluginAndRegistersTask()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1

                [project]
                name = "PluginDemo"
                version = "0.1.0"

                [build.plugins]
                sample = { project = "tools/Sample/Sample.csproj" }
                """);
            string builderAssembly = typeof(IBuilderPlugin).Assembly.Location;
            Write(root, "tools/Sample/Sample.csproj", $"""
                <Project Sdk="Microsoft.NET.Sdk">
                  <PropertyGroup>
                    <TargetFramework>net11.0</TargetFramework>
                    <Nullable>enable</Nullable>
                    <ImplicitUsings>enable</ImplicitUsings>
                  </PropertyGroup>
                  <ItemGroup>
                    <Reference Include="Resonate.Builder">
                      <HintPath>{EscapeXml(builderAssembly)}</HintPath>
                    </Reference>
                  </ItemGroup>
                </Project>
                """);
            Write(root, "tools/Sample/SamplePlugin.cs", """
                using Resonate.Builder;

                namespace SamplePlugin;

                public sealed class SamplePlugin : IBuilderPlugin
                {
                    public BuilderPluginMetadata Metadata => new(
                        "sample.plugin",
                        "1.2.3",
                        BuilderPluginApi.Version,
                        Capabilities: ["sample.task"],
                        Permissions: ["read-config"]);

                    public void Register(BuilderPluginContext context)
                    {
                        DelegatePass pass = new(
                            "write-output",
                            PassScope.Global,
                            ["pluginInput", "pluginOutputPath"],
                            ["pluginOutput"],
                            [],
                            (passContext, cancellationToken) =>
                            {
                                cancellationToken.ThrowIfCancellationRequested();
                                string input = passContext.Blackboard.Get<string>("pluginInput");
                                string path = passContext.Blackboard.Get<string>("pluginOutputPath");
                                string output = input.ToUpperInvariant();
                                File.WriteAllText(path, output);
                                passContext.Blackboard.Set("pluginOutput", output);
                                return ValueTask.CompletedTask;
                            });
                        Pipeline pipeline = Pipeline.Create("sample.pipeline", [pass]);
                        ResourceUri taskUri = ResourceUri.Parse("task://sample/write");
                        context.RegisterTask(new BuilderTask(taskUri, pipeline));
                        context.RegisterAlias("sample.write", taskUri);
                    }
                }
                """);

            string outputPath = Path.Combine(root, "plugin-output.txt");
            ConfigMap config = new();
            config.Set("pluginInput", "hello");
            config.Set("pluginOutputPath", outputPath);
            BuilderPluginHostOptions options = new()
            {
                CommandTimeout = TimeSpan.FromSeconds(120),
            };

            await RunPluginHostScenarioAsync(root, outputPath, config, options);
        }
        finally
        {
            DeleteDirectoryWithRetry(root);
        }
    }

    private static async Task RunPluginHostScenarioAsync(
        string root,
        string outputPath,
        ConfigMap config,
        BuilderPluginHostOptions options)
    {
        using (BuilderPluginHost host = await BuilderPluginHost.LoadAsync(root, config, options))
        {
            LoadedBuilderPlugin loaded = Assert.Single(host.Plugins);
            Assert.Equal("sample", loaded.Name);
            Assert.Equal("sample.plugin", loaded.Metadata.Id);
            Assert.Equal("1.2.3", loaded.Metadata.Version);
            Assert.Equal(["sample.task"], loaded.Metadata.Capabilities);
            Assert.Equal(["read-config"], loaded.Metadata.Permissions);
            Assert.False(loaded.FromCache);
            Assert.NotNull(loaded.SourceProjectPath);
            Assert.Equal(
                "tools/Sample/Sample.csproj",
                Path.GetRelativePath(root, loaded.SourceProjectPath!).Replace('\\', '/'));
            Assert.Equal(
                "task://sample/write",
                host.Tasks.ResolveTaskUri("sample.write").ToString());

            TaskExecutionReport report = await host.Tasks.ExecuteAsync("sample.write", config);
            Assert.True(
                report.Succeeded,
                string.Join("; ", report.Diagnostics.Select(diagnostic => diagnostic.Message)));
            TaskExecutionResult result = Assert.Single(report.Results);
            Assert.Equal(TaskStatus.Succeeded, result.Status);
            Assert.Equal("HELLO", File.ReadAllText(outputPath));
        }

        using (BuilderPluginHost cached = await BuilderPluginHost.LoadAsync(root, config, options))
        {
            LoadedBuilderPlugin loaded = Assert.Single(cached.Plugins);
            Assert.True(loaded.FromCache);
            Assert.Equal("sample.plugin", loaded.Metadata.Id);
        }
    }

    private static void DeleteDirectoryWithRetry(string path)
    {
        for (int attempt = 0; attempt < 5; attempt++)
        {
            if (!Directory.Exists(path))
            {
                return;
            }
            try
            {
                Directory.Delete(path, recursive: true);
                return;
            }
            catch (Exception exception) when (
                exception is IOException or UnauthorizedAccessException
                && attempt < 4)
            {
                GC.Collect();
                GC.WaitForPendingFinalizers();
                GC.Collect();
                Thread.Sleep(50);
            }
        }
        if (Directory.Exists(path))
        {
            Directory.Delete(path, recursive: true);
        }
    }

    [Fact]
    public async Task PluginHostReportsMissingPluginProject()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1

                [project]
                name = "MissingPlugin"

                [build.plugins]
                missing = { project = "tools/Missing/Missing.csproj" }
                """);
            BuilderException error = await Assert.ThrowsAsync<BuilderException>(
                () => BuilderPluginHost.LoadAsync(root));
            Assert.Equal("plugin.project-missing", error.Code);
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }
}
