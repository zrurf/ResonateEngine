using Xunit;

namespace Resonate.Builder.Tests;

public class RuntimePackTests
{
    [Fact]
    public void StageCopiesNativeAndManagedFilesDeterministically()
    {
        string root = Path.Combine(Path.GetTempPath(), $"resonate-runtime-pack-{Guid.NewGuid():N}");
        try
        {
            string pack = Path.Combine(root, "pack");
            string native = Path.Combine(pack, "runtimes", "win-x64", "native");
            string managed = Path.Combine(pack, "runtimes", "win-x64", "lib", "net11.0");
            Directory.CreateDirectory(native);
            Directory.CreateDirectory(managed);
            File.WriteAllText(Path.Combine(native, "hostfxr.dll"), "hostfxr");
            File.WriteAllText(Path.Combine(native, "hostpolicy.dll"), "hostpolicy");
            File.WriteAllText(Path.Combine(native, "coreclr.dll"), "coreclr");
            File.WriteAllText(Path.Combine(native, "clrjit.dll"), "clrjit");
            File.WriteAllText(Path.Combine(native, "z-native.dll"), "native");
            File.WriteAllText(Path.Combine(managed, "System.Runtime.dll"), "managed");
            File.WriteAllText(Path.Combine(managed, "a-managed.dll"), "managed-a");

            string destination = Path.Combine(root, "app");
            string[] copied = RuntimePackStager.Stage(pack, "win-x64", "net11.0", destination).ToArray();
            Assert.Equal(
                ["System.Runtime.dll", "a-managed.dll", "clrjit.dll", "coreclr.dll", "hostfxr.dll", "hostpolicy.dll", "z-native.dll"],
                copied);
            Assert.Equal("coreclr", File.ReadAllText(Path.Combine(destination, "coreclr.dll")));
            Assert.Equal("managed-a", File.ReadAllText(Path.Combine(destination, "a-managed.dll")));

            RuntimePackStager.ValidateBundledRuntime(destination, "win-x64");
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void StageRejectsMissingPackDirectories()
    {
        string root = Path.Combine(Path.GetTempPath(), $"resonate-runtime-pack-{Guid.NewGuid():N}");
        try
        {
            Directory.CreateDirectory(root);
            BuilderException missingNative = Assert.Throws<BuilderException>(
                () => RuntimePackStager.Stage(root, "win-x64", "net11.0", Path.Combine(root, "out")));
            Assert.Equal("runtime.pack-missing-native", missingNative.Code);

            Directory.CreateDirectory(Path.Combine(root, "runtimes", "win-x64", "native"));
            BuilderException missingManaged = Assert.Throws<BuilderException>(
                () => RuntimePackStager.Stage(root, "win-x64", "net11.0", Path.Combine(root, "out")));
            Assert.Equal("runtime.pack-missing-managed", missingManaged.Code);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void ValidateBundledRuntimeRejectsIncompleteBundle()
    {
        string directory = Path.Combine(Path.GetTempPath(), $"resonate-runtime-bundle-{Guid.NewGuid():N}");
        try
        {
            Directory.CreateDirectory(directory);
            File.WriteAllText(Path.Combine(directory, "hostfxr.dll"), "hostfxr");
            File.WriteAllText(Path.Combine(directory, "hostpolicy.dll"), "hostpolicy");
            BuilderException error = Assert.Throws<BuilderException>(
                () => RuntimePackStager.ValidateBundledRuntime(directory, "win-x64"));
            Assert.Equal("runtime.bundle-incomplete", error.Code);
            Assert.Contains("coreclr.dll", error.Message);
        }
        finally
        {
            if (Directory.Exists(directory))
            {
                Directory.Delete(directory, recursive: true);
            }
        }
    }
}
