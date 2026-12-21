using Xunit;

namespace Resonate.Builder.Tests;

public class ConfigSchemaTests
{
    private static ConfigSchema SampleSchema()
    {
        return new ConfigSchema()
            .Add("name", ConfigFieldType.String, required: true)
            .Add(
                "mode",
                ConfigFieldType.String,
                defaultValue: "dev",
                allowedValues: ["dev", "release"])
            .Add(
                "jobs",
                ConfigFieldType.Integer,
                defaultValue: "4",
                minimum: 1,
                maximum: 8)
            .Add("timeout", ConfigFieldType.Number, minimum: 0.1, maximum: 10)
            .Add("verbose", ConfigFieldType.Boolean, defaultValue: "false");
    }

    [Fact]
    public void SchemaAppliesDefaultsAndValidatesTypesRangesAndAllowedValues()
    {
        ConfigSchema schema = SampleSchema();
        ConfigMap config = new();
        config.Set("name", "demo");
        config.Set("timeout", "1.5");

        IReadOnlyList<BuilderDiagnostic> diagnostics = schema.Validate(config);
        Assert.Empty(diagnostics);
        Assert.False(config.TryGet("mode", out _));
        ConfigMap effective = schema.ApplyDefaults(config);
        Assert.True(effective.TryGet("mode", out string? mode));
        Assert.Equal("dev", mode);
        Assert.True(effective.TryGet("jobs", out string? jobs));
        Assert.Equal("4", jobs);
        Assert.True(effective.TryGet("verbose", out string? verbose));
        Assert.Equal("false", verbose);
        Assert.False(config.TryGet("mode", out _));

        ConfigMap invalid = new();
        invalid.Set("mode", "staging");
        invalid.Set("jobs", "0");
        invalid.Set("timeout", "not-a-number");
        invalid.Set("verbose", "maybe");
        IReadOnlyList<BuilderDiagnostic> errors = schema.Validate(invalid);
        Assert.Contains(errors, error => error.Message.Contains("name"));
        Assert.Contains(errors, error => error.Message.Contains("not one of [dev, release]"));
        Assert.Contains(errors, error => error.Message.Contains("minimum 1"));
        Assert.Contains(errors, error => error.Message.Contains("finite number"));
        Assert.Contains(errors, error => error.Message.Contains("not a boolean"));
        Assert.All(errors, error => Assert.Equal("config.schema-invalid", error.Code));

        ConfigMap rangeError = new();
        rangeError.Set("name", "demo");
        rangeError.Set("jobs", "9");
        rangeError.Set("timeout", "0");
        IReadOnlyList<BuilderDiagnostic> rangeErrors = schema.Validate(rangeError);
        Assert.Equal(2, rangeErrors.Count);
        Assert.Contains(rangeErrors, error => error.Message.Contains("jobs") && error.Message.Contains("maximum 8"));
        Assert.Contains(rangeErrors, error => error.Message.Contains("timeout") && error.Message.Contains("below minimum"));
    }

    [Fact]
    public void SchemaAddRejectsInvalidFieldDeclarations()
    {
        Assert.Throws<BuilderException>(() => new ConfigSchema().Add("", ConfigFieldType.String));
        Assert.Throws<BuilderException>(() => new ConfigSchema().Add("bad key", ConfigFieldType.String));
        ConfigSchema duplicate = new();
        duplicate.Add("x", ConfigFieldType.String);
        Assert.Throws<BuilderException>(() => duplicate.Add("x", ConfigFieldType.Integer));
        Assert.Throws<BuilderException>(() =>
            new ConfigSchema().Add("number", ConfigFieldType.Integer, defaultValue: "abc"));
        Assert.Throws<BuilderException>(() =>
            new ConfigSchema().Add(
                "bounded",
                ConfigFieldType.Integer,
                minimum: 10,
                maximum: 1));
        Assert.Throws<BuilderException>(() =>
            new ConfigSchema().Add("nan-min", ConfigFieldType.Number, minimum: double.NaN));
        Assert.Throws<BuilderException>(() =>
            new ConfigSchema().Add(
                "infinite-max",
                ConfigFieldType.Number,
                maximum: double.PositiveInfinity));
        Assert.Throws<BuilderException>(() =>
            new ConfigSchema().Add(
                "mode",
                ConfigFieldType.String,
                defaultValue: "staging",
                allowedValues: ["dev", "release"]));
    }

    [Fact]
    public async Task TaskRegistryAppliesSchemaDefaultsAndRejectsInvalidTaskConfig()
    {
        DelegatePass pass = new(
            "config-pass",
            PassScope.Global,
            ["mode", "jobs"],
            ["used"],
            [],
            (context, _) =>
            {
                string mode = context.Blackboard.Get<string>("mode");
                string jobs = context.Blackboard.Get<string>("jobs");
                context.Blackboard.Set("used", $"{mode}:{jobs}");
                return ValueTask.CompletedTask;
            });
        ConfigSchema schema = new ConfigSchema()
            .Add("mode", ConfigFieldType.String, defaultValue: "dev")
            .Add("jobs", ConfigFieldType.Integer, required: true, minimum: 1);
        ResourceUri taskUri = ResourceUri.Parse("task://test/config");
        TaskRegistry registry = new();
        registry.Register(new BuilderTask(
            taskUri,
            Pipeline.Create("test.config", [pass]),
            configSchema: schema));
        ConfigMap config = new();
        config.Set("jobs", "2");
        TaskExecutionReport success = await registry.ExecuteAsync(taskUri.ToString(), config);
        Assert.True(success.Succeeded);
        TaskExecutionResult result = Assert.Single(success.Results);
        Assert.Equal(TaskStatus.Succeeded, result.Status);
        Assert.NotNull(result.Outputs);
        Assert.Equal("dev:2", result.Outputs!["used"]);
        Assert.Equal("dev", result.Outputs!["mode"]);
        Assert.Equal("2", result.Outputs!["jobs"]);

        ConfigMap invalid = new();
        invalid.Set("jobs", "not-an-integer");
        TaskExecutionReport failure = await registry.ExecuteAsync(taskUri.ToString(), invalid);
        Assert.False(failure.Succeeded);
        TaskExecutionResult failed = Assert.Single(failure.Results);
        Assert.Equal(TaskStatus.Failed, failed.Status);
        Assert.Equal("config.schema-invalid", failed.ErrorCode);
        Assert.Null(failed.Report);
        Assert.Contains(failure.Diagnostics, diagnostic =>
            diagnostic.Code == "config.schema-invalid"
            && diagnostic.Message.Contains("jobs"));
    }

    [Fact]
    public void SchemaMergeCombinesDisjointFieldsAcceptsIdenticalAndRejectsConflicts()
    {
        ConfigSchema plugin = new ConfigSchema()
            .Add("mode", ConfigFieldType.String, defaultValue: "dev", allowedValues: ["dev", "release"])
            .Add("jobs", ConfigFieldType.Integer, minimum: 1);
        ConfigSchema task = new ConfigSchema()
            .Add("mode", ConfigFieldType.String, defaultValue: "dev", allowedValues: ["dev", "release"])
            .Add("profile", ConfigFieldType.String, defaultValue: "default");
        ConfigSchema merged = plugin.Merge(task);
        Assert.Equal(["mode", "jobs", "profile"], merged.Fields.Select(field => field.Name));
        Assert.Equal(2, plugin.Fields.Count);
        Assert.Equal(2, task.Fields.Count);
        ConfigMap config = new();
        config.Set("jobs", "2");
        IReadOnlyList<BuilderDiagnostic> diagnostics = merged.Validate(config);
        Assert.Empty(diagnostics);

        ConfigSchema conflicting = new ConfigSchema()
            .Add("mode", ConfigFieldType.String, defaultValue: "release");
        BuilderException error = Assert.Throws<BuilderException>(() => plugin.Merge(conflicting));
        Assert.Equal("config.schema-conflict", error.Code);
        Assert.Contains("mode", error.Message);
        Assert.Equal(2, plugin.Fields.Count);
    }
}
