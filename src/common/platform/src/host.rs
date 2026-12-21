//! Compile-time and host-detected platform facts for diagnostics and capabilities

use std::fmt;

/// Operating-system family reported by the platform layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OperatingSystem {
    Windows,
    Linux,
    Android,
    MacOS,
    IOS,
    Unknown,
}

impl OperatingSystem {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Android => "android",
            Self::MacOS => "macos",
            Self::IOS => "ios",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for OperatingSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// CPU architecture family reported by the platform layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CpuArchitecture {
    X86,
    X86_64,
    Arm,
    Aarch64,
    Riscv64,
    Unknown,
}

impl CpuArchitecture {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86 => "x86",
            Self::X86_64 => "x86_64",
            Self::Arm => "arm",
            Self::Aarch64 => "aarch64",
            Self::Riscv64 => "riscv64",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for CpuArchitecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Byte order of the host target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endianness {
    Little,
    Big,
}

impl Endianness {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Little => "little",
            Self::Big => "big",
        }
    }
}

impl fmt::Display for Endianness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Immutable host facts collected at startup; hardware/display facts are composed separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostInfo {
    pub os: OperatingSystem,
    pub architecture: CpuArchitecture,
    pub pointer_width_bits: u8,
    pub endianness: Endianness,
    pub logical_cpu_count: u32,
    pub page_size_bytes: u32,
    pub physical_memory_bytes: Option<u64>,
}

impl HostInfo {
    /// Detect facts for the current host/target.
    pub fn current() -> Self {
        Self {
            os: detect_os(),
            architecture: detect_architecture(),
            pointer_width_bits: usize::BITS as u8,
            endianness: detect_endianness(),
            logical_cpu_count: std::thread::available_parallelism()
                .map(|count| u32::try_from(count.get()).unwrap_or(u32::MAX))
                .unwrap_or(1),
            page_size_bytes: detect_page_size(),
            physical_memory_bytes: detect_physical_memory(),
        }
    }

    pub const fn os_name(&self) -> &'static str {
        self.os.as_str()
    }

    pub const fn architecture_name(&self) -> &'static str {
        self.architecture.as_str()
    }

    pub const fn endianness_name(&self) -> &'static str {
        self.endianness.as_str()
    }
}

fn detect_os() -> OperatingSystem {
    if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else if cfg!(target_os = "linux") {
        OperatingSystem::Linux
    } else if cfg!(target_os = "android") {
        OperatingSystem::Android
    } else if cfg!(target_os = "macos") {
        OperatingSystem::MacOS
    } else if cfg!(target_os = "ios") {
        OperatingSystem::IOS
    } else {
        OperatingSystem::Unknown
    }
}

fn detect_architecture() -> CpuArchitecture {
    if cfg!(target_arch = "x86") {
        CpuArchitecture::X86
    } else if cfg!(target_arch = "x86_64") {
        CpuArchitecture::X86_64
    } else if cfg!(target_arch = "arm") {
        CpuArchitecture::Arm
    } else if cfg!(target_arch = "aarch64") {
        CpuArchitecture::Aarch64
    } else if cfg!(target_arch = "riscv64") {
        CpuArchitecture::Riscv64
    } else {
        CpuArchitecture::Unknown
    }
}

fn detect_endianness() -> Endianness {
    if cfg!(target_endian = "little") {
        Endianness::Little
    } else {
        Endianness::Big
    }
}

#[cfg(windows)]
fn detect_page_size() -> u32 {
    let mut info = windows_sys::Win32::System::SystemInformation::SYSTEM_INFO::default();
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemInfo(&mut info);
    }
    if info.dwPageSize == 0 {
        4096
    } else {
        info.dwPageSize
    }
}

#[cfg(unix)]
fn detect_page_size() -> u32 {
    let value = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if value > 0 {
        u32::try_from(value).unwrap_or(4096)
    } else {
        4096
    }
}

#[cfg(not(any(windows, unix)))]
fn detect_page_size() -> u32 {
    4096
}

#[cfg(windows)]
fn detect_physical_memory() -> Option<u64> {
    let mut status = windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX>(
        ) as u32,
        ..Default::default()
    };
    let ok =
        unsafe { windows_sys::Win32::System::SystemInformation::GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some(status.ullTotalPhys)
}

#[cfg(unix)]
fn detect_physical_memory() -> Option<u64> {
    let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
    if pages <= 0 {
        return None;
    }
    let page_size = u64::from(detect_page_size());
    if page_size == 0 {
        return None;
    }
    u64::try_from(pages).ok()?.checked_mul(page_size)
}

#[cfg(not(any(windows, unix)))]
fn detect_physical_memory() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_host_info_is_populated() {
        let info = HostInfo::current();
        assert_ne!(info.os_name(), "");
        assert_ne!(info.architecture_name(), "");
        assert!(matches!(info.pointer_width_bits, 32 | 64));
        assert!(info.logical_cpu_count >= 1);
        assert!(info.page_size_bytes > 0);
        if let Some(bytes) = info.physical_memory_bytes {
            assert!(bytes > 0);
        }
    }
}
