using System.Diagnostics;
using Xunit;

namespace Resonate.Builder.Tests;

public class ProcessRunnerHardeningTests
{
    private static string CreateTempDirectory()
    {
        string path = Path.Combine(Path.GetTempPath(), $"resonate-process-hardening-{Guid.NewGuid():N}");
        Directory.CreateDirectory(path);
        return path;
    }

    private static void DeleteDirectory(string root)
    {
        try
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
        catch (IOException)
        {
        }
    }

    private static bool IsProcessAlive(int processId)
    {
        try
        {
            using Process process = Process.GetProcessById(processId);
            return !process.HasExited;
        }
        catch (ArgumentException)
        {
            return false;
        }
        catch (InvalidOperationException)
        {
            return false;
        }
    }

    private static void TryKillProcess(int processId)
    {
        if (processId <= 0)
        {
            return;
        }
        try
        {
            using Process process = Process.GetProcessById(processId);
            if (!process.HasExited)
            {
                process.Kill(entireProcessTree: true);
            }
        }
        catch (Exception exception) when (exception is ArgumentException or InvalidOperationException or System.ComponentModel.Win32Exception)
        {
        }
    }

    [Fact]
    public async Task ProcessRunnerSupportsEnvironmentIsolation()
    {
        string root = CreateTempDirectory();
        string parentKey = $"RESONATE_PARENT_ONLY_{Guid.NewGuid():N}";
        Environment.SetEnvironmentVariable(parentKey, "parent-secret");
        try
        {
            bool windows = OperatingSystem.IsWindows();
            string fileName;
            string[] arguments;
            Dictionary<string, string> environment = new(StringComparer.Ordinal)
            {
                ["RESONATE_CHILD_ONLY"] = "child-value",
            };
            if (windows)
            {
                fileName = Environment.GetEnvironmentVariable("ComSpec") ?? "cmd.exe";
                string? systemRoot = Environment.GetEnvironmentVariable("SystemRoot");
                if (!string.IsNullOrEmpty(systemRoot))
                {
                    environment["SystemRoot"] = systemRoot;
                }
                arguments = ["/c", $"echo %RESONATE_CHILD_ONLY%;%{parentKey}%"];
            }
            else
            {
                fileName = "/bin/sh";
                arguments = ["-c", $"printf '%s;%s' \"$RESONATE_CHILD_ONLY\" \"${parentKey}\""];
            }

            ProcessResult result = await ProcessRunner.RunAsync(
                new ProcessRequest(
                    fileName,
                    arguments,
                    root,
                    Environment: environment,
                    InheritEnvironment: false));
            Assert.True(result.Succeeded, result.StandardError);
            Assert.Contains("child-value", result.StandardOutput);
            Assert.DoesNotContain("parent-secret", result.StandardOutput);
        }
        finally
        {
            Environment.SetEnvironmentVariable(parentKey, null);
            DeleteDirectory(root);
        }
    }

    [Fact]
    public async Task ProcessRunnerCancellationTerminatesChildProcessTree()
    {
        string root = CreateTempDirectory();
        string pidFile = Path.Combine(root, "child.pid");
        int childProcessId = 0;
        try
        {
            bool windows = OperatingSystem.IsWindows();
            string fileName;
            string[] arguments;
            if (windows)
            {
                fileName = "powershell";
                string script =
                    "$p = Start-Process -FilePath 'cmd.exe' "
                    + "-ArgumentList '/c ping -n 30 127.0.0.1 > nul' "
                    + "-PassThru -WindowStyle Hidden; "
                    + "Set-Content -Path 'child.pid' -Value $p.Id; "
                    + "Start-Sleep -Seconds 30";
                arguments = ["-NoProfile", "-NonInteractive", "-Command", script];
            }
            else
            {
                fileName = "/bin/sh";
                arguments = ["-c", "sleep 30 & echo $! > child.pid; wait"];
            }

            using CancellationTokenSource cancellation = new();
            Task<ProcessResult> running = ProcessRunner.RunAsync(
                new ProcessRequest(
                    fileName,
                    arguments,
                    root,
                    Timeout: TimeSpan.FromSeconds(20)),
                cancellation.Token);
            Stopwatch waitForChild = Stopwatch.StartNew();
            while (waitForChild.Elapsed < TimeSpan.FromSeconds(10))
            {
                if (File.Exists(pidFile)
                    && int.TryParse(File.ReadAllText(pidFile).Trim(), out int parsed)
                    && parsed > 0)
                {
                    childProcessId = parsed;
                    break;
                }
                await Task.Delay(50);
            }
            Assert.True(childProcessId > 0, "child process did not publish its pid");
            Assert.True(IsProcessAlive(childProcessId), "child process should start alive");

            cancellation.Cancel();
            ProcessResult result = await running;
            Assert.True(result.Cancelled || result.TimedOut);

            Stopwatch waitForExit = Stopwatch.StartNew();
            while (waitForExit.Elapsed < TimeSpan.FromSeconds(5) && IsProcessAlive(childProcessId))
            {
                await Task.Delay(50);
            }
            Assert.False(IsProcessAlive(childProcessId), "child process survived cancellation");
        }
        finally
        {
            TryKillProcess(childProcessId);
            DeleteDirectory(root);
        }
    }
}
