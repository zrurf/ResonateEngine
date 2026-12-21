using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace Resonate.Builder;

/// <summary>
/// OS-level child process containment: a Windows Job Object with
/// KILL_ON_JOB_CLOSE or a POSIX process group, with best-effort fallback to
/// <see cref="Process.Kill(bool)"/> when containment cannot be established.
/// </summary>
internal sealed class ProcessTree : IDisposable
{
    private const int JobObjectExtendedLimitInformationClass = 9;
    private const uint JobObjectLimitKillOnJobClose = 0x00002000;

    private IntPtr _job;
    private bool _unixProcessGroup;
    private int _processId;

    private ProcessTree()
    {
    }

    public static ProcessTree Attach(Process process)
    {
        ProcessTree tree = new();
        if (OperatingSystem.IsWindows())
        {
            tree.AttachWindows(process);
        }
        else
        {
            tree.AttachUnix(process);
        }
        return tree;
    }

    public void Kill(Process process)
    {
        if (OperatingSystem.IsWindows())
        {
            if (_job != IntPtr.Zero)
            {
                try
                {
                    TerminateJobObject(_job, 1);
                }
                catch (Exception exception) when (exception is DllNotFoundException or EntryPointNotFoundException)
                {
                }
            }
            KillProcessTree(process);
            return;
        }

        if (_unixProcessGroup)
        {
            try
            {
                _ = kill(-_processId, 9);
            }
            catch (Exception exception) when (exception is DllNotFoundException or EntryPointNotFoundException)
            {
            }
        }
        KillProcessTree(process);
    }

    public void Dispose()
    {
        if (_job != IntPtr.Zero)
        {
            try
            {
                _ = CloseHandle(_job);
            }
            catch (Exception exception) when (exception is DllNotFoundException or EntryPointNotFoundException)
            {
            }
            _job = IntPtr.Zero;
        }
    }

    private static void KillProcessTree(Process process)
    {
        try
        {
            if (!process.HasExited)
            {
                process.Kill(entireProcessTree: true);
            }
        }
        catch (InvalidOperationException)
        {
            // Process exited concurrently.
        }
        catch (Win32Exception)
        {
            // Best-effort termination.
        }
        catch (NotSupportedException)
        {
            // Platform does not support tree enumeration.
        }
    }

    private void AttachWindows(Process process)
    {
        IntPtr job = IntPtr.Zero;
        try
        {
            job = CreateJobObjectW(IntPtr.Zero, null);
            if (job == IntPtr.Zero)
            {
                return;
            }
            JobObjectExtendedLimitInformation information = new()
            {
                BasicLimitInformation = new JobObjectBasicLimitInformation
                {
                    LimitFlags = JobObjectLimitKillOnJobClose,
                },
            };
            uint length = (uint)Marshal.SizeOf<JobObjectExtendedLimitInformation>();
            if (!SetInformationJobObject(job, JobObjectExtendedLimitInformationClass, ref information, length)
                || !AssignProcessToJobObject(job, process.Handle))
            {
                _ = CloseHandle(job);
                return;
            }
            _job = job;
        }
        catch (Exception exception) when (exception is
            DllNotFoundException or EntryPointNotFoundException or InvalidOperationException or Win32Exception)
        {
            if (job != IntPtr.Zero)
            {
                try
                {
                    _ = CloseHandle(job);
                }
                catch (Exception closeException) when (closeException is
                    DllNotFoundException or EntryPointNotFoundException)
                {
                }
            }
        }
    }

    private void AttachUnix(Process process)
    {
        _processId = process.Id;
        try
        {
            if (setpgid(_processId, _processId) == 0)
            {
                _unixProcessGroup = true;
            }
        }
        catch (Exception exception) when (exception is
            DllNotFoundException or EntryPointNotFoundException or InvalidOperationException)
        {
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JobObjectBasicLimitInformation
    {
        public long PerProcessUserTimeLimit;
        public long PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize;
        public UIntPtr MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass;
        public uint SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IoCounters
    {
        public ulong ReadOperationCount;
        public ulong WriteOperationCount;
        public ulong OtherOperationCount;
        public ulong ReadTransferCount;
        public ulong WriteTransferCount;
        public ulong OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JobObjectExtendedLimitInformation
    {
        public JobObjectBasicLimitInformation BasicLimitInformation;
        public IoCounters IoInfo;
        public UIntPtr ProcessMemoryLimit;
        public UIntPtr JobMemoryLimit;
        public UIntPtr PeakProcessMemoryUsed;
        public UIntPtr PeakJobMemoryUsed;
    }

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateJobObjectW(IntPtr lpJobAttributes, string? lpName);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetInformationJobObject(
        IntPtr hJob,
        int infoClass,
        ref JobObjectExtendedLimitInformation info,
        uint length);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool AssignProcessToJobObject(IntPtr hJob, IntPtr hProcess);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool TerminateJobObject(IntPtr hJob, uint exitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CloseHandle(IntPtr hObject);

    [DllImport("libc", SetLastError = true)]
    private static extern int setpgid(int pid, int pgid);

    [DllImport("libc", SetLastError = true)]
    private static extern int kill(int pid, int signal);
}
