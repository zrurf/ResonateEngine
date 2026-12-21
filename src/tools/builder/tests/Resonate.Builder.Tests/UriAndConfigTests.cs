using Xunit;

namespace Resonate.Builder.Tests;

public class UriAndConfigTests
{
    [Fact]
    public void ResourceUriParsesAndNormalizesScheme()
    {
        ResourceUri uri = ResourceUri.Parse("TASK://path/to/cook_assets");
        Assert.Equal("task", uri.Scheme);
        Assert.Equal("path/to/cook_assets", uri.Path);
        Assert.Equal("task://path/to/cook_assets", uri.ToString());
        Assert.True(ResourceUri.TryParse("pipeline://cook_assets", out ResourceUri? parsed));
        Assert.Equal("pipeline://cook_assets", parsed!.ToString());
    }

    [Theory]
    [InlineData("")]
    [InlineData("task:/path")]
    [InlineData("task://")]
    [InlineData("task:///path")]
    [InlineData("task://path/")]
    [InlineData("task://a//b")]
    [InlineData("task://a/../b")]
    [InlineData("task://a/./b")]
    [InlineData("task://a b")]
    [InlineData("task://a?x=1")]
    [InlineData("1task://a")]
    public void ResourceUriRejectsInvalidInput(string input)
    {
        Assert.False(ResourceUri.TryParse(input, out _));
    }

    [Fact]
    public void AliasTableResolvesAliasesAndCanonicalUris()
    {
        UriAliasTable aliases = new();
        ResourceUri target = ResourceUri.Parse("task://path/to/cook_assets");
        aliases.RegisterAlias("cook_assets", target);
        Assert.Equal(target, aliases.Resolve("cook_assets"));
        Assert.Equal(target, aliases.Resolve("task://path/to/cook_assets"));
        Assert.Equal(1, aliases.Count);

        BuilderException duplicate = Assert.Throws<BuilderException>(
            () => aliases.RegisterAlias("cook_assets", target));
        Assert.Equal("uri.duplicate-alias", duplicate.Code);

        BuilderException reserved = Assert.Throws<BuilderException>(
            () => aliases.RegisterAlias("task://other", target));
        Assert.Equal("uri.alias-reserved", reserved.Code);

        BuilderException unknown = Assert.Throws<BuilderException>(() => aliases.Resolve("missing"));
        Assert.Equal("uri.unknown", unknown.Code);

        Assert.True(aliases.RemoveAlias("cook_assets"));
        Assert.False(aliases.RemoveAlias("cook_assets"));
    }

    [Fact]
    public void ConfigMapFlattensJsonAndProvidesTypedGetters()
    {
        ConfigMap config = ConfigMap.FromJson("""
        {
          "project": { "name": "demo", "targets": ["win", "linux"] },
          "build": { "count": 3, "fast": true, "ratio": 1.5 }
        }
        """);
        Assert.Equal("demo", config.GetString("project.name"));
        Assert.Equal("linux", config.GetString("project.targets.1"));
        Assert.Equal(3, config.GetInt64("build.count"));
        Assert.True(config.GetBool("build.fast"));
        Assert.Equal(1.5, config.GetDouble("build.ratio"));
        config.Set("build.count", "4");
        Assert.Equal(4, config.GetInt64("build.count"));
        Assert.True(config.TryGet("project.name", out string? name));
        Assert.Equal("demo", name);

        BuilderException missing = Assert.Throws<BuilderException>(
            () => config.GetString("project.missing"));
        Assert.Equal("config.missing-key", missing.Code);
        BuilderException invalid = Assert.Throws<BuilderException>(
            () => config.GetInt64("project.name"));
        Assert.Equal("config.invalid-value", invalid.Code);
    }

    [Fact]
    public void ConfigMapFlattensTomlAndRejectsMalformedToml()
    {
        ConfigMap config = ConfigMap.FromToml("""
            [project]
            name = "demo"
            targets = ["win", "linux"]

            [build]
            count = 3
            fast = true
            ratio = 1.5
            """);
        Assert.Equal("demo", config.GetString("project.name"));
        Assert.Equal("linux", config.GetString("project.targets.1"));
        Assert.Equal(3, config.GetInt64("build.count"));
        Assert.True(config.GetBool("build.fast"));
        Assert.Equal(1.5, config.GetDouble("build.ratio"));
        Assert.Equal(
            "config.duplicate-key",
            Assert.Throws<BuilderException>(() => ConfigMap.FromToml("""
                "a.b" = 1
                [a]
                b = 2
                """)).Code);
        Assert.Equal(
            "config.invalid-toml",
            Assert.Throws<BuilderException>(() => ConfigMap.FromToml("[project")).Code);
    }

    [Fact]
    public void ConfigMapRejectsInvalidAndAmbiguousDocuments()
    {
        Assert.Equal(
            "config.duplicate-key",
            Assert.Throws<BuilderException>(
                () => ConfigMap.FromJson("""{"a.b": 1, "a": {"b": 2}}""")).Code);
        Assert.Equal(
            "config.null",
            Assert.Throws<BuilderException>(
                () => ConfigMap.FromJson("""{"a": null}""")).Code);
        Assert.Equal(
            "config.invalid",
            Assert.Throws<BuilderException>(() => ConfigMap.FromJson("[]")).Code);
        BuilderException invalidJson = Assert.Throws<BuilderException>(
            () => ConfigMap.FromJson("{"));
        Assert.Equal("config.invalid-json", invalidJson.Code);
    }
}
