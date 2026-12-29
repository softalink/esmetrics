use std::fs::OpenOptions;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream, UdpSocket};
use std::os::windows::io::{AsRawSocket, BorrowedSocket, RawSocket};
use std::sync::LazyLock;
use std::time::Duration;

use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_MORE_DATA, ERROR_NO_DATA, FILETIME, NO_ERROR, SYSTEMTIME,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock;
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW, GetSystemInfo, GetSystemTimeAsFileTime, GlobalMemoryStatusEx,
    MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION};

pub use windows_sys::Win32::Networking::WinSock::{
    POLLERR, POLLHUP, POLLIN, POLLOUT, SOCKET as RawFd, WSAPOLLFD as PollFd,
};

use super::LocalZone;
use crate::tz::windows::{Info, Transition, local};

/// A socket which [`poll`] skips.
pub const NO_FD: RawFd = WinSock::INVALID_SOCKET;

/// The events to poll for in order to see that the peer closes the connection. `WSAPoll` always reports it.
pub const HANGUP_EVENTS: i16 = 0;

/// 100 ns intervals between 1601-01-01, the epoch of `FILETIME`, and 1970-01-01.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

pub(crate) fn filetime_ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

/// Unix time in seconds.
pub(crate) fn filetime_unix_secs(t: FILETIME) -> u64 {
    filetime_ticks(t).saturating_sub(FILETIME_UNIX_EPOCH) / 10_000_000
}

fn utf16(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

/// Waits until something happens on one of `fds` and returns the number of these. `None` waits forever.
pub fn poll(fds: &mut [PollFd], timeout: Option<Duration>) -> io::Result<usize> {
    let millis = timeout.map_or(-1, |t| i32::try_from(t.as_millis()).unwrap_or(i32::MAX));
    // SAFETY: the pointer and length describe `fds`.
    let n = unsafe { WinSock::WSAPoll(fds.as_mut_ptr(), fds.len() as u32, millis) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// Shuts down both directions of a socket owned elsewhere, waking any thread blocked on it.
pub fn shutdown_fd(fd: RawFd) {
    // SAFETY: shutdown only takes the socket; the caller keeps it open.
    unsafe { WinSock::shutdown(fd, WinSock::SD_BOTH) };
    // A blocked accept or read isn't woken by the shutdown alone.
    // SAFETY: as above. All the pending requests of the socket are canceled.
    unsafe { windows_sys::Win32::System::IO::CancelIoEx(fd as _, std::ptr::null()) };
}

/// Shuts down the sending side of a socket owned elsewhere.
pub fn shutdown_write(fd: RawFd) {
    // SAFETY: shutdown only takes the socket; the caller keeps it open.
    unsafe { WinSock::shutdown(fd, WinSock::SD_SEND) };
}

fn set_option(conn: &TcpStream, level: i32, option: i32, value: i32) -> io::Result<()> {
    // SAFETY: the value pointer and length describe a live i32, and the socket is open.
    let result =
        unsafe { WinSock::setsockopt(tcp_fd(conn), level, option, (&raw const value).cast(), size_of::<i32>() as i32) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Enables TCP keep-alive probes every `period`. Failures only disable them.
pub fn set_keepalive(conn: &TcpStream, period: Duration) {
    let secs = i32::try_from(period.as_secs()).unwrap_or(i32::MAX);
    let _ = set_option(conn, WinSock::SOL_SOCKET, WinSock::SO_KEEPALIVE, 1);
    let _ = set_option(conn, WinSock::IPPROTO_TCP, WinSock::TCP_KEEPIDLE, secs);
    let _ = set_option(conn, WinSock::IPPROTO_TCP, WinSock::TCP_KEEPINTVL, secs);
}

/// Does nothing, as in Go: Windows has no `TCP_USER_TIMEOUT`.
pub fn set_user_timeout(_conn: &TcpStream, _timeout: Duration) -> io::Result<()> {
    Ok(())
}

/// The local time zone at the given Unix time.
pub fn local_zone(unix_secs: i64) -> Option<LocalZone> {
    let zone = local()?;
    let (offset, name, is_dst) = zone.at(unix_secs);
    Some(LocalZone { offset, name: name.to_owned(), is_dst })
}

/// The time zone of the system with the rules of this year.
pub(crate) fn time_zone_info() -> Option<Info> {
    // SAFETY: TIME_ZONE_INFORMATION is a plain C struct, for which all zeroes is a valid value.
    let mut info: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid out pointer.
    if unsafe { GetTimeZoneInformation(&raw mut info) } == TIME_ZONE_ID_INVALID {
        return None;
    }
    let transition = |t: SYSTEMTIME| Transition {
        month: t.wMonth,
        week: t.wDay,
        weekday: t.wDayOfWeek,
        secs: i64::from(t.wHour) * 3600 + i64::from(t.wMinute) * 60 + i64::from(t.wSecond),
    };
    Some(Info {
        bias: info.Bias,
        std_bias: info.StandardBias,
        dst_bias: info.DaylightBias,
        std_name: utf16(&info.StandardName),
        dst_name: utf16(&info.DaylightName),
        changes: (info.StandardDate.wMonth > 0).then(|| (transition(info.StandardDate), transition(info.DaylightDate))),
    })
}

/// Seconds since the Unix epoch from the kernel's tick, which may be some milliseconds late.
pub(crate) fn coarse_unix_secs() -> Option<u64> {
    let mut now = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    // SAFETY: `now` is a valid out pointer.
    unsafe { GetSystemTimeAsFileTime(&raw mut now) };
    Some(filetime_unix_secs(now))
}

/// The size of the physical memory in bytes.
pub(crate) fn total_memory() -> io::Result<u64> {
    // SAFETY: MEMORYSTATUSEX is a plain C struct, for which all zeroes is a valid value.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is a valid out pointer, and it holds its own size.
    if unsafe { GlobalMemoryStatusEx(&raw mut status) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(status.ullTotalPhys)
}

/// The number of CPUs in the affinity mask of the process.
pub(crate) fn num_cpu() -> usize {
    let (mut process, mut system) = (0, 0);
    // SAFETY: both out pointers are valid, and the pseudo handle of the process needs no closing.
    let ok = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &raw mut process, &raw mut system) } != 0;
    if ok && process != 0 {
        return process.count_ones() as usize;
    }
    // The threads of the process are in several processor groups.
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// The size of a memory page in bytes.
pub fn page_size() -> u64 {
    // SAFETY: SYSTEM_INFO is a plain C struct, for which all zeroes is a valid value.
    let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid out pointer.
    unsafe { GetSystemInfo(&raw mut info) };
    u64::from(info.dwPageSize)
}

/// Fills `buf` with random bytes which nobody can guess.
pub fn fill_random(buf: &mut [u8]) -> io::Result<()> {
    let len = u32::try_from(buf.len()).map_err(io::Error::other)?;
    // SAFETY: the pointer and length describe `buf`. The flag allows for the missing algorithm.
    let status =
        unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), len, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status == 0 { Ok(()) } else { Err(io::Error::other(format!("BCryptGenRandom failed with status {status:#x}"))) }
}

/// The name of the host.
pub fn hostname() -> io::Result<String> {
    let mut buf = vec![0u16; 64];
    loop {
        let mut len = buf.len() as u32;
        // SAFETY: the pointer and `len` describe `buf`.
        if unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &raw mut len) } != 0 {
            return Ok(utf16(&buf));
        }
        let err = io::Error::last_os_error();
        // `len` is the needed length now.
        if err.raw_os_error() != Some(ERROR_MORE_DATA as i32) || len as usize <= buf.len() {
            return Err(err);
        }
        buf.resize(len as usize, 0);
    }
}

/// The name and the release of the system.
pub(crate) fn name_and_release() -> (&'static str, io::Result<String>) {
    static RELEASE: LazyLock<String> = LazyLock::new(|| {
        // SAFETY: OSVERSIONINFOW is a plain C struct, for which all zeroes is a valid value.
        let mut v: windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        v.dwOSVersionInfoSize = size_of_val(&v) as u32;
        // SAFETY: `v` is a valid out pointer, and it holds its own size. The call always succeeds.
        unsafe { RtlGetVersion(&raw mut v) };
        format!("{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)
    });
    ("windows", Ok(RELEASE.clone()))
}

/// Does nothing: new files get the access rights of their directory, as in Go.
pub fn set_mode(options: &mut OpenOptions, _mode: u32) -> &mut OpenOptions {
    options
}

/// Wakes the thread blocked in accepting connections at a listener owned elsewhere. Afterwards at most the connection
/// made here is accepted, so the thread must check whether it should stop.
pub fn shutdown_listener(fd: RawFd) {
    let listener = fd;
    let mut nonblocking = 1;
    // SAFETY: the caller keeps the socket open, and the argument is a valid pointer.
    unsafe { WinSock::ioctlsocket(listener, WinSock::FIONBIO, &raw mut nonblocking) };
    // Shutting a listener down doesn't end a blocked accept, but a connection does. It stays in the queue if the other
    // thread is only about to call accept.
    // SAFETY: SOCKADDR_STORAGE is a plain C struct, for which all zeroes is a valid value.
    let mut addr: WinSock::SOCKADDR_STORAGE = unsafe { std::mem::zeroed() };
    let mut len = size_of_val(&addr) as i32;
    // SAFETY: the pointers are valid, and `len` is the size of `addr`.
    if unsafe { WinSock::getsockname(listener, (&raw mut addr).cast(), &raw mut len) } != 0 {
        return;
    }
    match addr.ss_family {
        // SAFETY: the family says which struct `addr` holds.
        WinSock::AF_INET => unsafe {
            let ip = &raw mut (*(&raw mut addr).cast::<WinSock::SOCKADDR_IN>()).sin_addr;
            if (*ip).S_un.S_addr == 0 {
                (*ip).S_un.S_addr = u32::from_ne_bytes([127, 0, 0, 1]);
            }
        },
        // SAFETY: as above.
        WinSock::AF_INET6 => unsafe {
            let ip = &raw mut (*(&raw mut addr).cast::<WinSock::SOCKADDR_IN6>()).sin6_addr;
            if (*ip).u.Byte == [0; 16] {
                (*ip).u.Byte[15] = 1;
            }
        },
        _ => {}
    }
    // SAFETY: `addr` is an address of `len` bytes, and the new socket is closed here only.
    unsafe {
        let s = WinSock::socket(i32::from(addr.ss_family), WinSock::SOCK_STREAM, 0);
        if s != WinSock::INVALID_SOCKET {
            WinSock::connect(s, (&raw const addr).cast(), len);
            WinSock::closesocket(s);
        }
    }
}

/// Returns another handle of an open TCP connection owned elsewhere.
///
/// # Safety
///
/// `fd` must stay open during the call.
pub unsafe fn dup_tcp(fd: RawFd) -> io::Result<TcpStream> {
    // SAFETY: guaranteed by the caller.
    let socket = unsafe { BorrowedSocket::borrow_raw(fd as RawSocket) };
    Ok(TcpStream::from(socket.try_clone_to_owned()?))
}

/// Interrupts a [`poll`] of another thread.
pub struct Waker {
    /// Only sockets can be polled. This one is connected to itself, so it gets nothing from others.
    socket: UdpSocket,
}

impl Waker {
    pub fn new() -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.connect(socket.local_addr()?)?;
        Ok(Self { socket })
    }

    /// Makes [`fd`](Self::fd) readable until [`clear`](Self::clear). Must not be called twice before that.
    pub fn wake(&self) {
        let _ = self.socket.send(&[0]);
    }

    /// Undoes one [`wake`](Self::wake).
    pub fn clear(&self) {
        let _ = self.socket.recv(&mut [0]);
    }

    /// The socket to poll for [`POLLIN`].
    pub fn fd(&self) -> RawFd {
        self.socket.as_raw_socket() as RawFd
    }
}

/// The socket of `conn`, for the functions here.
pub fn tcp_fd(conn: &TcpStream) -> RawFd {
    conn.as_raw_socket() as RawFd
}

/// The environment variable with the home directory of the user.
pub const HOME_VAR: &str = "USERPROFILE";

/// The DNS servers of the network adapters in use.
pub fn dns_servers() -> io::Result<Vec<IpAddr>> {
    const FLAGS: u32 = GAA_FLAG_SKIP_UNICAST | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    // Items of 8 bytes, since the structs need their alignment.
    let mut buf: Vec<u64> = vec![0; 2048];
    loop {
        let mut size = size_of_val(&buf[..]) as u32;
        let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `first` points to `size` writable bytes.
        let code = unsafe {
            GetAdaptersAddresses(u32::from(WinSock::AF_UNSPEC), FLAGS, std::ptr::null(), first, &raw mut size)
        };
        match code {
            ERROR_BUFFER_OVERFLOW => buf.resize(size as usize / 8 + 1, 0),
            // SAFETY: the call filled `buf` with a list of adapters, which only points into `buf`.
            NO_ERROR => return Ok(unsafe { dns_servers_of(first) }),
            ERROR_NO_DATA => return Ok(Vec::new()),
            _ => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
}

/// # Safety
///
/// `adapter` must be null or the start of a valid list.
unsafe fn dns_servers_of(mut adapter: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<IpAddr> {
    let mut servers = Vec::new();
    // SAFETY: guaranteed by the caller.
    while let Some(a) = unsafe { adapter.as_ref() } {
        adapter = a.Next;
        if a.OperStatus != IfOperStatusUp {
            continue;
        }
        let mut server = a.FirstDnsServerAddress;
        // SAFETY: as above.
        while let Some(s) = unsafe { server.as_ref() } {
            server = s.Next;
            // SAFETY: the family says which struct the address is.
            let ip = unsafe {
                match (*s.Address.lpSockaddr).sa_family {
                    WinSock::AF_INET => {
                        let addr = &*s.Address.lpSockaddr.cast::<WinSock::SOCKADDR_IN>();
                        IpAddr::V4(Ipv4Addr::from(addr.sin_addr.S_un.S_addr.to_ne_bytes()))
                    }
                    WinSock::AF_INET6 => {
                        let addr = &*s.Address.lpSockaddr.cast::<WinSock::SOCKADDR_IN6>();
                        IpAddr::V6(Ipv6Addr::from(addr.sin6_addr.u.Byte))
                    }
                    _ => continue,
                }
            };
            // Adapters without a server have these obsolete addresses.
            let is_placeholder = matches!(ip, IpAddr::V6(ip) if ip.segments()[0] == 0xfec0);
            if !is_placeholder && !servers.contains(&ip) {
                servers.push(ip);
            }
        }
    }
    servers
}
