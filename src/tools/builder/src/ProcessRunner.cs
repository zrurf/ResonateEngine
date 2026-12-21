using System.Diagnostics;
using System.Text;

namespace Resonate.Builder;

/// <summary>Which redirected standard stream produced an output line.</summary>
public enum ProcessStream
{
    StandardOutput,
    StandardError,
}

/// <summary>One complete line read from a child process stream.</summary>
public sealed record ProcessOutputLine(ProcessStream Stream, string Text);

public sealed record ProcessRequest(
    string FileName,
    IReadOnlyList<string> Arguments,
    string WorkingDirectory,
    IReadOnlyDictionary<string, string>? Environment = null,
    string? StandardInput = null,
    TimeSpan? Timeout = null,
    Action<ProcessOutputLine>? OnOutputLine = null,
    bool InheritEnvironment = true);

public sealed record ProcessResult(
    int ExitCode,
    string StandardOutput,
    string StandardError,
    bool TimedOut,
    bool Cancelled)
{
    public bool Succeeded => ExitCode == 0 && !TimedOut && !Cancelled;
}

/// <summary>Cross-platform subprocess runner using explicit argument lists (no shell).</summary>
public static class ProcessRunner
{
    public static async Task<ProcessResult> RunAsync(
        ProcessRequest request,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);
        if (string.IsNullOrWhiteSpace(request.FileName))
        {
            throw new BuilderException("process.invalid-command", "process file name must not be empty");
        }
        if (string.IsNullOrWhiteSpace(request.WorkingDirectory))
        {
            throw new BuilderException("process.invalid-workdir", "process working directory must not be empty");
        }
        string workingDirectory = Path.GetFullPath(request.WorkingDirectory);
        if (!Directory.Exists(workingDirectory))
        {
            throw new BuilderException(
                "process.invalid-workdir",
                $"process working directory '{workingDirectory}' does not exist");
        }

        ProcessStartInfo startInfo = new()
        {
            FileName = request.FileName,
            WorkingDirectory = workingDirectory,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            RedirectStandardInput = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };
        foreach (string argument in request.Arguments)
        {
            startInfo.ArgumentList.Add(argument);
        }
        if (!request.InheritEnvironment)
        {
            startInfo.Environment.Clear();
        }
        if (request.Environment is not null)
        {
            foreach ((string key, string value) in request.Environment)
            {
                startInfo.Environment[key] = value;
            }
        }

        cancellationToken.ThrowIfCancellationRequested();
        using Process process = new();
        process.StartInfo = startInfo;
        try
        {
            if (!process.Start())
            {
                throw new BuilderException(
                    "process.start-failed",
                    $"failed to start process '{request.FileName}'");
            }
        }
        catch (Exception exception) when (exception is not BuilderException)
        {
            throw new BuilderException(
                "process.start-failed",
                $"failed to start process '{request.FileName}' in '{workingDirectory}': {exception.Message}",
                exception);
        }

        using ProcessTree processTree = ProcessTree.Attach(process);
        using CancellationTokenSource? timeoutSource = request.Timeout is { } timeout
            ? new CancellationTokenSource(timeout)
            : null;
        using CancellationTokenSource linkedSource = timeoutSource is null
            ? CancellationTokenSource.CreateLinkedTokenSource(cancellationToken)
            : CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, timeoutSource.Token);

        object callbackLock = new();
        Exception? callbackFailure = null;
        void Dispatch(ProcessOutputLine line)
        {
            if (request.OnOutputLine is null)
            {
                return;
            }
            lock (callbackLock)
            {
                if (callbackFailure is not null)
                {
                    return;
                }
                try
                {
                    request.OnOutputLine(line);
                }
                catch (Exception exception)
                {
                    callbackFailure = exception;
                    processTree.Kill(process);
                }
            }
        }

        Task<string> stdoutTask = ReadStreamAsync(
            process.StandardOutput,
            ProcessStream.StandardOutput,
            Dispatch);
        Task<string> stderrTask = ReadStreamAsync(
            process.StandardError,
            ProcessStream.StandardError,
            Dispatch);
        Task stdinTask = WriteStandardInputAsync(process, request.StandardInput, linkedSource.Token);

        bool timedOut = false;
        bool cancelled = false;
        try
        {
            await process.WaitForExitAsync(linkedSource.Token);
        }
        catch (OperationCanceledException)
        {
            cancelled = cancellationToken.IsCancellationRequested;
            timedOut = !cancelled && timeoutSource is { IsCancellationRequested: true };
            processTree.Kill(process);
            try
            {
                await process.WaitForExitAsync(CancellationToken.None);
            }
            catch (InvalidOperationException)
            {
                // Process already exited.
            }
        }

        try
        {
            await stdinTask;
        }
        catch (OperationCanceledException)
        {
            // Process termination closes stdin; cancellation is reported below.
        }
        string standardOutput = await SafeReadAsync(stdoutTask);
        string standardError = await SafeReadAsync(stderrTask);
        int exitCode;
        try
        {
            exitCode = process.HasExited ? process.ExitCode : -1;
        }
        catch (InvalidOperationException)
        {
            exitCode = -1;
        }
        if (callbackFailure is not null)
        {
            throw new BuilderException(
                "process.callback-failed",
                $"process output callback failed: {callbackFailure.Message}",
                callbackFailure);
        }
        return new ProcessResult(exitCode, standardOutput, standardError, timedOut, cancelled);
    }

    private static async Task<string> ReadStreamAsync(
        StreamReader reader,
        ProcessStream stream,
        Action<ProcessOutputLine>? dispatch)
    {
        StringBuilder output = new();
        StringBuilder line = new();
        char[] buffer = new char[4096];
        while (true)
        {
            int read = await reader.ReadAsync(buffer.AsMemory(0, buffer.Length), CancellationToken.None);
            if (read == 0)
            {
                break;
            }
            output.Append(buffer, 0, read);
            if (dispatch is null)
            {
                continue;
            }
            for (int index = 0; index < read; index++)
            {
                char character = buffer[index];
                if (character == '\n')
                {
                    if (line.Length > 0 && line[^1] == '\r')
                    {
                        line.Length--;
                    }
                    string text = line.ToString();
                    line.Clear();
                    dispatch(new ProcessOutputLine(stream, text));
                }
                else
                {
                    line.Append(character);
                }
            }
        }
        if (dispatch is not null && line.Length > 0)
        {
            if (line[^1] == '\r')
            {
                line.Length--;
            }
            dispatch(new ProcessOutputLine(stream, line.ToString()));
        }
        return output.ToString();
    }

    private static async Task WriteStandardInputAsync(
        Process process,
        string? input,
        CancellationToken cancellationToken)
    {
        try
        {
            if (input is not null)
            {
                await process.StandardInput.WriteAsync(input.AsMemory(), cancellationToken);
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception exception) when (exception is IOException or ObjectDisposedException or InvalidOperationException)
        {
            // Process may exit before consuming stdin.
        }
        finally
        {
            try
            {
                process.StandardInput.Close();
            }
            catch (Exception exception) when (exception is IOException or ObjectDisposedException or InvalidOperationException)
            {
            }
        }
    }

    public static Task<ProcessResult> RunAsync(
        string fileName,
        IReadOnlyList<string> arguments,
        string workingDirectory,
        CancellationToken cancellationToken = default)
    {
        return RunAsync(new ProcessRequest(fileName, arguments, workingDirectory), cancellationToken);
    }

    private static async Task<string> SafeReadAsync(Task<string> task)
    {
        try
        {
            return await task;
        }
        catch (IOException)
        {
            return string.Empty;
        }
        catch (ObjectDisposedException)
        {
            return string.Empty;
        }
    }

}
