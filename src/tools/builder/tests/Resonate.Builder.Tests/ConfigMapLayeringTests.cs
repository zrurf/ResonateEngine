using Xunit;

namespace Resonate.Builder.Tests;

public sealed class ConfigMapLayeringTests : IDisposable
{
    private readonly string _directory;

    public ConfigMapLayeringTests()
    {
        _directory = Path.Combine(
            Path.GetTempPath(),
            $"resonate-config-{Guid.NewGuid():N}");
        Directory.CreateDirectory(_directory);
    }

    public void Dispose()
    {
        if (Directory.Exists(_directory))
        {
            Directory.Delete(_directory, recursive: true);
        }
    }

    [Fact]
    public void ConfigMapLoadsFilesClonesAndMergesLayersInOrder()
    {
        string jsonPath = Path.Combine(_directory, "base.json");
        string tomlPath = Path.Combine(_directory, "override.toml");
        File.WriteAllText(jsonPath, """
            {"build": {"profile": "dev", "fast": true}, "project": {"name": "demo"}}
            """);
        File.WriteAllText(tomlPath, """
            [build]
            profile = "release"
            count = 4
            """);

        ConfigMap baseMap = ConfigMap.FromFile(jsonPath);
        ConfigMap overrideMap = ConfigMap.FromFile(tomlPath);
        ConfigMap merged = ConfigMap.FromLayers(baseMap, overrideMap);
        Assert.Equal("release", merged.GetString("build.profile"));
        Assert.True(merged.GetBool("build.fast"));
        Assert.Equal(4, merged.GetInt64("build.count"));
        Assert.Equal("demo", merged.GetString("project.name"));
        Assert.Equal(
            new[] { "build.count", "build.fast", "build.profile", "project.name" },
            merged.Keys.ToArray());
        Assert.Equal("dev", baseMap.GetString("build.profile"));
        Assert.Equal("release", overrideMap.GetString("build.profile"));

        ConfigMap clone = baseMap.Clone();
        clone.Set("build.profile", "shipping");
        Assert.Equal("dev", baseMap.GetString("build.profile"));
        Assert.Equal("shipping", clone.GetString("build.profile"));
        baseMap.Overlay(overrideMap);
        Assert.Equal("release", baseMap.GetString("build.profile"));
        Assert.True(baseMap.GetBool("build.fast"));

        string unsupported = Path.Combine(_directory, "config.yaml");
        File.WriteAllText(unsupported, "build: {}");
        Assert.Equal(
            "config.unsupported-format",
            Assert.Throws<BuilderException>(() => ConfigMap.FromFile(unsupported)).Code);
        Assert.Equal(
            "config.io",
            Assert.Throws<BuilderException>(
                () => ConfigMap.FromFile(Path.Combine(_directory, "missing.toml"))).Code);
        Assert.Equal(
            "config.invalid-path",
            Assert.Throws<BuilderException>(() => ConfigMap.FromFile(" ")).Code);
    }

    [Fact]
    public void ConfigMapLoadsEnvironmentWithDeterministicFlattening()
    {
        string prefix = $"RESONATE_TEST_{Guid.NewGuid():N}_".ToUpperInvariant();
        string[] names =
        [
            prefix + "BUILD__PROFILE",
            prefix + "PACKAGE__COUNT",
            prefix + "TOP",
        ];
        Environment.SetEnvironmentVariable(names[0], "release");
        Environment.SetEnvironmentVariable(names[1], "7");
        Environment.SetEnvironmentVariable(names[2], "value");
        try
        {
            ConfigMap env = ConfigMap.FromEnvironment(prefix);
            Assert.Equal("release", env.GetString("build.profile"));
            Assert.Equal(7, env.GetInt64("package.count"));
            Assert.Equal("value", env.GetString("top"));
            Assert.Equal(new[] { "build.profile", "package.count", "top" }, env.Keys.ToArray());

            ConfigMap merged = ConfigMap.FromJson("""
                {"build": {"profile": "dev", "other": "keep"}}
                """);
            merged.OverlayEnvironment(prefix);
            Assert.Equal("release", merged.GetString("build.profile"));
            Assert.Equal("keep", merged.GetString("build.other"));
            Assert.Equal(7, merged.GetInt64("package.count"));
            Assert.Equal("value", merged.GetString("top"));

            Environment.SetEnvironmentVariable(prefix, "invalid");
            Assert.Equal(
                "config.invalid-key",
                Assert.Throws<BuilderException>(() => ConfigMap.FromEnvironment(prefix)).Code);
            Assert.Equal(
                "config.invalid-prefix",
                Assert.Throws<BuilderException>(() => ConfigMap.FromEnvironment("")).Code);
        }
        finally
        {
            Environment.SetEnvironmentVariable(prefix, null);
            foreach (string name in names)
            {
                Environment.SetEnvironmentVariable(name, null);
            }
        }
    }
}
