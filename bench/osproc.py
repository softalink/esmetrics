"""What the benchmarks need from the operating system: CPU time and memory of a process, CPU pinning, and stopping a server.

The memory counters keep the names of `/proc/<pid>/status`. On Windows `VmRSS` and `VmHWM` are the working set and its peak, `RssAnon`
is the private working set, and `VmCommitPeak` is the peak of the private bytes, which count against the commit limit of the system.
"""
import contextlib, os, re, signal, subprocess

WINDOWS = os.name == "nt"
# Two physical cores for the server and the other two for the clients. Linux numbers the hyper-threads of the i7-7700
# as 0-3 and 4-7, Windows as the pairs 0-1, 2-3, ...
SERVER_CPUS, CLIENT_CPUS = ("0,1,2,3", "4,5,6,7") if WINDOWS else ("0,1,4,5", "2,3,6,7")

if WINDOWS:
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = kernel32.GetCurrentProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.SetProcessAffinityMask.argtypes = [wintypes.HANDLE, ctypes.c_size_t]
    kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(ctypes.c_uint64)] * 4
    kernel32.K32GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
    # Ctrl+Break reaches only the processes which share a console with the sender, and there is none over ssh.
    kernel32.AllocConsole()

    class MemoryCounters(ctypes.Structure):  # PROCESS_MEMORY_COUNTERS_EX2
        _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD)] + [(n, ctypes.c_size_t) for n in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
            "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage", "PrivateUsage", "PrivateWorkingSetSize")] + [
            ("SharedCommitUsage", ctypes.c_uint64)]

    def check(ok):
        if not ok:
            raise ctypes.WinError(ctypes.get_last_error())

    @contextlib.contextmanager
    def opened(pid):
        h = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not h:
            raise ProcessLookupError(pid)
        try:
            yield h
        finally:
            kernel32.CloseHandle(h)

    def cpu_seconds(pid):
        times = [ctypes.c_uint64() for _ in range(4)]
        with opened(pid) as h:
            check(kernel32.GetProcessTimes(h, *map(ctypes.byref, times)))
        return (times[2].value + times[3].value) / 1e7

    def status_kb(pid):
        m = MemoryCounters(cb=ctypes.sizeof(MemoryCounters))
        with opened(pid) as h:
            check(kernel32.K32GetProcessMemoryInfo(h, ctypes.byref(m), m.cb))
        return {"VmRSS": m.WorkingSetSize // 1024, "VmHWM": m.PeakWorkingSetSize // 1024,
                "RssAnon": m.PrivateWorkingSetSize // 1024, "VmCommitPeak": m.PeakPagefileUsage // 1024}

    def cpu_model():
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as k:
            return winreg.QueryValueEx(k, "ProcessorNameString")[0].strip()

    def host_state():
        """The settings of the host which influence the results."""
        text = lambda cmd: subprocess.run(["powershell", "-NoProfile", cmd], capture_output=True, text=True).stdout.strip()
        return {"cpu_percent_start": text("(Get-Counter '\\Processor(_Total)\\% Processor Time' -SampleInterval 2).CounterSamples.CookedValue"),
                "power_scheme": text("powercfg /getactivescheme"),
                "defender": text("(Get-MpComputerStatus).RealTimeProtectionEnabled")}

    def pin(cpus):
        check(kernel32.SetProcessAffinityMask(kernel32.GetCurrentProcess(), sum(1 << int(c) for c in cpus.split(","))))

    def start(args, **kwargs):
        """Starts a process which `interrupt` can reach."""
        return subprocess.Popen(args, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP, **kwargs)

    def popen(cpus, args, **kwargs):
        """Starts a pinned process. It inherits the affinity, so it sees it from its first instruction on."""
        pin(cpus)
        try:
            return start(args, **kwargs)
        finally:
            pin(CLIENT_CPUS)

    def interrupt(proc):
        proc.send_signal(signal.CTRL_BREAK_EVENT)

else:
    TICKS = os.sysconf("SC_CLK_TCK")

    def cpu_seconds(pid):
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / TICKS

    def status_kb(pid):
        with open(f"/proc/{pid}/status") as f:
            return {k: int(v) for k, v in re.findall(r"^(Vm\w+|Rss\w+):\s+(\d+) kB", f.read(), re.M)}

    def cpu_model():
        with open("/proc/cpuinfo") as f:
            m = re.search(r"^model name\s*:\s*(.+)$", f.read(), re.M)
        return m[1] if m else None

    def host_state():
        return {"loadavg_start": os.getloadavg()}

    def pin(cpus):
        os.sched_setaffinity(0, {int(c) for c in cpus.split(",")})

    start = subprocess.Popen

    def popen(cpus, args, **kwargs):
        return subprocess.Popen(["taskset", "-c", cpus, *args], **kwargs)

    def interrupt(proc):
        proc.send_signal(signal.SIGINT)


def stop(proc):
    """Stops a server gracefully, so that it writes everything to disk."""
    if proc.poll() is None:
        interrupt(proc)
        try:
            proc.wait(300)
        except subprocess.TimeoutExpired:
            # It must not disturb the next run. The caller still fails.
            proc.kill()
            raise


# The programs of upstream, and their names here.
PROGRAMS = {
    "victoria-metrics": "esmetrics", "vmagent": "esmagent", "vmalert": "esmalert", "vmalert-tool": "esmalert-tool", "vmauth": "esmauth",
    "vmbackup": "esbackup", "vmctl": "esmctl", "vminsert": "esinsert", "vmrestore": "esrestore", "vmselect": "esselect",
    "vmstorage": "esstorage",
}


def binary(directory, app):
    """The path of a program, which has the name of upstream's: a build of cargo, also one from before the renaming, or a program of a release."""
    names = (PROGRAMS[app], f"{PROGRAMS[app]}.exe", app, f"{app}-prod", f"{app}.exe", f"{app}-windows-amd64-prod.exe")
    return next(p for p in (f"{directory}/{name}" for name in names) if os.path.exists(p))
