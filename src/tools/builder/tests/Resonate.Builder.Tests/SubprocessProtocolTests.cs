using Xunit;

namespace Resonate.Builder.Tests;

public class SubprocessProtocolTests
{
    [Fact]
    public void ProtocolEventsRoundTripAsJsonLines()
    {
        BuilderDiagnostic diagnostic = new(
            "build.warning",
            DiagnosticSeverity.Warning,
            "something looks off",
            "compile");
        SubprocessEvent[] events =
        [
            SubprocessEvent.Started("plan-1", "build", "starting"),
            SubprocessEvent.Progress(2, 5, "packages", "plan-1", "build"),
            SubprocessEvent.FromDiagnostic(diagnostic, "plan-1", "build"),
            SubprocessEvent.FromArtifact(
                new SubprocessArtifact(
                    "artifact://out/Game.dll",
                    "out/Game.dll",
                    42,
                    new string('a', 64)),
                "plan-1",
                "build"),
            SubprocessEvent.Completed(true, 0, 1234, "plan-1", "build", "done"),
        ];
        foreach (SubprocessEvent subprocessEvent in events)
        {
            string line = SubprocessProtocol.Serialize(subprocessEvent);
            Assert.DoesNotContain('\n', line);
            Assert.True(
                SubprocessProtocol.TryParseLine(line, out SubprocessEvent? parsed, out string? error),
                error);
            Assert.Equal(subprocessEvent, parsed);
        }
        string progressLine = SubprocessProtocol.Serialize(events[1]);
        Assert.Contains("\"type\":\"progress\"", progressLine);
        Assert.Contains("\"current\":2", progressLine);
        string diagnosticLine = SubprocessProtocol.Serialize(events[2]);
        Assert.Contains("\"type\":\"diagnostic\"", diagnosticLine);
        Assert.Contains("\"severity\":\"warning\"", diagnosticLine);
    }

    [Fact]
    public void ProtocolParserRejectsMalformedAndInvalidEvents()
    {
        string[] invalidLines =
        [
            "",
            "not json",
            "[]",
            "{}",
            """{"protocol":2,"type":"started"}""",
            """{"protocol":1,"type":"mystery"}""",
            """{"protocol":1,"type":"progress","current":3,"total":2}""",
            """{"protocol":1,"type":"progress","current":1}""",
            """{"protocol":1,"type":"progress"}""",
            """{"protocol":1,"type":"diagnostic"}""",
            """{"protocol":1,"type":"artifact","artifact":{"uri":"not-a-uri"}}""",
            """{"protocol":1,"type":"artifact","artifact":{"uri":"artifact://a","sha256":"abc"}}""",
            """{"protocol":1,"type":"result","succeeded":true}""",
        ];
        foreach (string line in invalidLines)
        {
            Assert.False(
                SubprocessProtocol.TryParseLine(line, out SubprocessEvent? parsed, out string? error),
                line);
            Assert.Null(parsed);
            Assert.False(string.IsNullOrWhiteSpace(error));
            BuilderException exception = Assert.Throws<BuilderException>(
                () => SubprocessProtocol.ParseLine(line));
            Assert.Equal("process.protocol-invalid", exception.Code);
        }

        BuilderException serialization = Assert.Throws<BuilderException>(
            () => SubprocessProtocol.Serialize(
                new SubprocessEvent
                {
                    Type = SubprocessEventType.Result,
                    Succeeded = true,
                }));
        Assert.Equal("process.protocol-invalid", serialization.Code);

        List<BuilderDiagnostic> diagnostics = [];
        IReadOnlyList<SubprocessEvent> parsedEvents = SubprocessProtocol.ParseLines(
            [
                SubprocessProtocol.Serialize(SubprocessEvent.Started("p", "t")),
                "bad",
                SubprocessProtocol.Serialize(SubprocessEvent.Completed(true, 0)),
            ],
            diagnostics);
        Assert.Equal(2, parsedEvents.Count);
        Assert.Single(diagnostics);
        Assert.Equal("process.protocol-invalid", diagnostics[0].Code);
    }

    [Fact]
    public async Task ProcessRunnerStreamsOutputLinesAndPreservesCapturedText()
    {
        string workingDirectory = Path.Combine(
            Path.GetTempPath(),
            $"resonate-process-protocol-{Guid.NewGuid():N}");
        Directory.CreateDirectory(workingDirectory);
        try
        {
            bool windows = OperatingSystem.IsWindows();
            string fileName = windows ? "cmd" : "/bin/sh";
            string[] arguments = windows
                ? ["/c", "echo out-line&&echo err-line 1>&2"]
                : ["-c", "printf 'out-line\\n'; printf 'err-line\\n' >&2"];
            List<ProcessOutputLine> lines = [];
            ProcessResult result = await ProcessRunner.RunAsync(
                new ProcessRequest(
                    fileName,
                    arguments,
                    workingDirectory,
                    OnOutputLine: line =>
                    {
                        lock (lines)
                        {
                            lines.Add(line);
                        }
                    }));
            Assert.True(result.Succeeded, result.StandardError);
            Assert.Contains(
                lines,
                line => line.Stream == ProcessStream.StandardOutput && line.Text == "out-line");
            Assert.Contains(
                lines,
                line => line.Stream == ProcessStream.StandardError && line.Text.Trim() == "err-line");
            Assert.Equal("out-line", result.StandardOutput.Trim());
            Assert.Equal("err-line", result.StandardError.Trim());
        }
        finally
        {
            Directory.Delete(workingDirectory, recursive: true);
        }
    }
}
