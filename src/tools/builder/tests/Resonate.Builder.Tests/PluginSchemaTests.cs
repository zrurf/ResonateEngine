using Xunit;

namespace Resonate.Builder.Tests;

public class PluginSchemaTests
{
    private static string EscapeXml(string value) =>
        value.Replace("&", "&amp;").Replace("<", "&lt;").Replace(">", "&gt;");

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    [Fact]
    public async Task PluginMetadataSchemaIsInheritedByTasksWithoutOwnSchema()
    {
        string root = Path.Combine(Path.GetTempPath(), $"resonate-builder-schema-{Guid.NewGuid():N}");
        Directory.CreateDirectory(root);
        try
        {
            Write(root, "resonate.toml", """
                schema = 1

                [project]
                name = "SchemaPluginDemo"
                version = "0.1.0"

                [build.plugins]
                schema = { project = "tools/SchemaPlugin/SchemaPlugin.csproj" }
                """);
            string builderAssembly = typeof(IBuilderPlugin).Assembly.Location;
            Write(root, "tools/SchemaPlugin/SchemaPlugin.csproj", $"""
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
            Write(root, "tools/SchemaPlugin/SchemaPlugin.cs", """
                using Resonate.Builder;

                namespace SchemaPlugin;

                public sealed class SchemaTaskPlugin : IBuilderPlugin
                {
                    public BuilderPluginMetadata Metadata => new(
                        "schema.plugin",
                        "1.0.0",
                        BuilderPluginApi.Version,
                        ConfigSchema: new ConfigSchema()
                            .Add("pluginMode", ConfigFieldType.String, defaultValue: "fast", allowedValues: ["fast", "slow"])
                            .Add("pluginLimit", ConfigFieldType.Integer, required: true, minimum: 1));

                    public void Register(BuilderPluginContext context)
                    {
                        DelegatePass pass = new(
                            "schema-pass",
                            PassScope.Global,
                            ["pluginMode", "pluginLimit"],
                            ["out"],
                            [],
                            (passContext, _) =>
                            {
                                string mode = passContext.Blackboard.Get<string>("pluginMode");
                                string limit = passContext.Blackboard.Get<string>("pluginLimit");
                                passContext.Blackboard.Set("out", $"{mode}:{limit}");
                                return ValueTask.CompletedTask;
                            });
                        context.RegisterTask(new BuilderTask(
                            ResourceUri.Parse("task://schema/run"),
                            Pipeline.Create("schema.pipeline", [pass])));
                        context.RegisterAlias("schema.run", ResourceUri.Parse("task://schema/run"));
                    }
                }
                """);

            BuilderPluginHostOptions options = new()
            {
                CommandTimeout = TimeSpan.FromSeconds(120),
            };
            ConfigMap valid = new();
            valid.Set("pluginLimit", "3");
            using BuilderPluginHost host = await BuilderPluginHost.LoadAsync(root, valid, options);
            LoadedBuilderPlugin loaded = Assert.Single(host.Plugins);
            Assert.NotNull(loaded.Metadata.ConfigSchema);
            TaskExecutionReport success = await host.Tasks.ExecuteAsync("schema.run", valid);
            Assert.True(
                success.Succeeded,
                string.Join("; ", success.Diagnostics.Select(diagnostic => diagnostic.Message)));
            TaskExecutionResult result = Assert.Single(success.Results);
            Assert.Equal(TaskStatus.Succeeded, result.Status);
            Assert.Equal("fast:3", result.Outputs!["out"]);

            ConfigMap invalid = new();
            invalid.Set("pluginLimit", "0");
            TaskExecutionReport failure = await host.Tasks.ExecuteAsync("schema.run", invalid);
            Assert.False(failure.Succeeded);
            TaskExecutionResult failed = Assert.Single(failure.Results);
            Assert.Equal("config.schema-invalid", failed.ErrorCode);
            Assert.Contains(failure.Diagnostics, diagnostic =>
                diagnostic.Code == "config.schema-invalid"
                && diagnostic.Message.Contains("pluginLimit"));
        }
        finally
        {
            for (int attempt = 0; attempt < 5 && Directory.Exists(root); attempt++)
            {
                try
                {
                    Directory.Delete(root, recursive: true);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    GC.Collect();
                    GC.WaitForPendingFinalizers();
                    Thread.Sleep(50);
                }
            }
        }
    }
}
