using System.Text.Json;
using Xunit;

namespace Resonate.Builder.Tests;

public class CSharpPackageBuildTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-builder-cs-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void Write(string root, string relativePath, string content)
    {
        string full = Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, content);
    }

    private static string ProjectXml(string assemblyName) => $"""
        <Project Sdk="Microsoft.NET.Sdk">
          <PropertyGroup>
            <TargetFramework>net11.0</TargetFramework>
            <AssemblyName>{assemblyName}</AssemblyName>
            <Nullable>enable</Nullable>
            <ImplicitUsings>enable</ImplicitUsings>
            <EnableDefaultCompileItems>false</EnableDefaultCompileItems>
            <TreatWarningsAsErrors>true</TreatWarningsAsErrors>
            <Deterministic>true</Deterministic>
          </PropertyGroup>
          <ItemGroup>
            <Compile Include="src/**/*.cs" />
          </ItemGroup>
        </Project>
        """;

    [Fact]
    public async Task CSharpPackagesComposeSingleGameAssemblyAndRespectModuleSelection()
    {
        string root = CreateTempDirectory();
        try
        {
            Write(root, "resonate.toml", """
                schema = 1
                [project]
                name = "CSharpDemo"
                [packages]
                include = ["packages"]
                [modules]
                enabled = ["demo.a"]
                """);
            Write(root, "packages/contracts/Resonate.Contracts.csproj", ProjectXml("Resonate.Contracts"));
            Write(root, "packages/contracts/src/Marker.cs", """
                namespace Demo.Contracts;
                public static class Marker
                {
                    public const int Value = 42;
                }
                """);
            Write(root, "packages/contracts/resonate.package.toml", """
                schema = 1
                [package]
                name = "contracts"
                dependencies = []
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "contracts"
                project = "Resonate.Contracts.csproj"
                [build.cache]
                inputs = ["src/**", "*.csproj"]
                """);

            Write(root, "packages/module-a/ModuleA.csproj", ProjectXml("ModuleA"));
            Write(root, "packages/module-a/src/ModuleAInfo.cs", """
                namespace Demo.ModuleA;
                public static class ModuleAInfo
                {
                    public static int Value => Demo.Contracts.Marker.Value;
                }
                """);
            Write(root, "packages/module-a/resonate.package.toml", """
                schema = 1
                [package]
                name = "module-a"
                dependencies = ["contracts"]
                [module]
                id = "demo.a"
                version = "1.0.0"
                [module.contributions]
                services = ["demo.a.service"]
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-module"
                project = "ModuleA.csproj"
                [build.cache]
                inputs = ["src/**", "*.csproj"]
                """);

            Write(root, "packages/module-b/ModuleB.csproj", ProjectXml("ModuleB"));
            Write(root, "packages/module-b/src/ModuleB.cs", "namespace Demo.ModuleB; this is intentionally invalid C#");
            Write(root, "packages/module-b/resonate.package.toml", """
                schema = 1
                [package]
                name = "module-b"
                dependencies = ["contracts"]
                [module]
                id = "demo.b"
                version = "1.0.0"
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-module"
                project = "ModuleB.csproj"
                [build.cache]
                inputs = ["src/**", "*.csproj"]
                """);

            Write(root, "packages/game-assembly/resonate.package.toml", """
                schema = 1
                [package]
                name = "game-assembly"
                dependencies = ["contracts"]
                [build]
                tool = "builder"
                task = "csharp"
                [build.csharp]
                role = "game-assembly"
                project = "GameAssembly.csproj"
                assembly_name = "Resonate.GameAssembly"
                [build.cache]
                inputs = ["*.toml"]
                """);

            PackageBuildOptions options = new()
            {
                EnableCache = true,
                MaxParallelism = 2,
            };
            PackageBuildReport report = await PackageBuildService.BuildAsync(root, options);
            Assert.True(report.Succeeded, string.Join("\n", report.Diagnostics.Select(d => $"{d.Code}: {d.Message}")));
            Assert.Equal(["contracts", "module-a", "game-assembly"], report.Results.Select(result => result.Manifest.Name).ToArray());
            Assert.DoesNotContain(report.Results, result => result.Manifest.Name == "module-b");
            Assert.All(report.Results, result => Assert.False(result.CacheHit));

            PackageBuildResult contracts = report.ByPackage["contracts"];
            Assert.Contains(contracts.Artifacts, artifact => artifact.RelativePath == "Resonate.Contracts.dll");
            PackageBuildResult moduleA = report.ByPackage["module-a"];
            PackageArtifact contribution = Assert.Single(moduleA.Artifacts);
            Assert.Equal("module-contribution.json", contribution.RelativePath);
            Assert.True(File.Exists(contribution.FullPath));

            PackageBuildResult assembly = report.ByPackage["game-assembly"];
            PackageArtifact gameAssembly = Assert.Single(
                assembly.Artifacts,
                artifact => artifact.RelativePath == "Resonate.GameAssembly.dll");
            Assert.True(new FileInfo(gameAssembly.FullPath).Length > 0);
            Assert.DoesNotContain(assembly.Artifacts, artifact => artifact.RelativePath.EndsWith("ModuleA.dll", StringComparison.OrdinalIgnoreCase));
            Assert.DoesNotContain(assembly.Artifacts, artifact => artifact.RelativePath.EndsWith("ModuleB.dll", StringComparison.OrdinalIgnoreCase));
            Assert.Single(
                assembly.Artifacts,
                artifact => artifact.RelativePath.EndsWith(".dll", StringComparison.OrdinalIgnoreCase));
            PackageArtifact moduleManifest = Assert.Single(
                assembly.Artifacts,
                artifact => artifact.RelativePath == "module-manifest.json");
            using (JsonDocument summary = JsonDocument.Parse(File.ReadAllText(moduleManifest.FullPath)))
            {
                JsonElement jsonRoot = summary.RootElement;
                Assert.Equal(1, jsonRoot.GetProperty("schema").GetInt32());
                JsonElement entry = jsonRoot.GetProperty("entry");
                Assert.Equal("csharp-game-assembly", entry.GetProperty("kind").GetString());
                Assert.Equal("game-assembly", entry.GetProperty("package").GetString());
                Assert.Equal("Resonate.GameAssembly", entry.GetProperty("name").GetString());
                Assert.Equal("Resonate.GameAssembly.dll", entry.GetProperty("artifact").GetString());
                JsonElement module = Assert.Single(jsonRoot.GetProperty("modules").EnumerateArray());
                Assert.Equal("demo.a", module.GetProperty("id").GetString());
                Assert.Equal("1.0.0", module.GetProperty("version").GetString());
                Assert.Equal("module-a", module.GetProperty("package").GetString());
                Assert.Equal("csharp", module.GetProperty("language").GetString());
                Assert.Equal("packages/module-a/ModuleA.csproj", module.GetProperty("project").GetString());
                Assert.Equal(
                    "demo.a.service",
                    Assert.Single(module.GetProperty("contributions").GetProperty("services").EnumerateArray()).GetString());
                Assert.Empty(module.GetProperty("dependencies").EnumerateArray());
            }

            string generatedDirectory = Path.Combine(root, ".build", "gen", "csharp", "game-assembly", "game-assembly");
            string registration = File.ReadAllText(Path.Combine(generatedDirectory, "GameAssemblyRegistration.g.cs"));
            Assert.Contains("demo.a", registration, StringComparison.Ordinal);
            Assert.DoesNotContain("demo.b", registration, StringComparison.Ordinal);
            string generatedProject = File.ReadAllText(Path.Combine(generatedDirectory, "GameAssembly.csproj"));
            Assert.Contains("ModuleAInfo.cs", generatedProject, StringComparison.Ordinal);
            Assert.DoesNotContain("ModuleB.cs", generatedProject, StringComparison.Ordinal);
            Assert.Contains("Resonate.Contracts.dll", generatedProject, StringComparison.Ordinal);

            PackageBuildReport second = await PackageBuildService.BuildAsync(root, options);
            Assert.True(second.Succeeded, string.Join("\n", second.Diagnostics));
            Assert.All(second.Results, result => Assert.True(result.CacheHit));
            Assert.Equal(report.Results.Select(result => result.Manifest.Name), second.Results.Select(result => result.Manifest.Name));
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }
}
