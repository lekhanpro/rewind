//! What namespaces leave open, closed for one process and all it starts: the user's key rings, and sockets of the
//! desktop that have a name but no file.

use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

/// Prepared in the parent, because little is allowed between fork and exec.
pub struct Confine {
    ruleset: Option<OwnedFd>,
    filter: Vec<libc::sock_filter>,
}

/// LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET and LANDLOCK_SCOPE_SIGNAL, since Linux 6.12.
const SCOPES: u64 = 3;

fn ruleset() -> Option<OwnedFd> {
    // struct landlock_ruleset_attr: files and ports stay unrestricted, or bwrap could not mount.
    let attr: [u64; 3] = [0, 0, SCOPES];
    // SAFETY: the pointer and size describe `attr`, and the kernel gives back a new descriptor or -1.
    unsafe {
        let size = size_of_val(&attr);
        let fd = libc::syscall(libc::SYS_landlock_create_ruleset, &attr, size, 0);
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd as i32))
    }
}

impl Confine {
    /// Without a network namespace of its own a command shares the host's abstract sockets: the session bus, X11 and
    /// others that would run anything for it. Landlock keeps them away. Where the kernel is too old for that, a command
    /// with network gets no Unix sockets at all; pairs of connected ones still work.
    pub fn new(network: bool) -> Confine {
        Self::with(network, ruleset())
    }

    pub fn with(network: bool, ruleset: Option<OwnedFd>) -> Confine {
        let filter = filter(network && ruleset.is_none());
        Confine { ruleset, filter }
    }

    /// Runs between fork and exec: system calls only, no memory is allocated.
    pub fn enter(&self) -> io::Result<()> {
        // SAFETY: plain system calls; `program` points into `self.filter`, which outlives the call.
        unsafe {
            // A fresh session ring. Fails only where there are no key rings.
            libc::syscall(libc::SYS_keyctl, libc::KEYCTL_JOIN_SESSION_KEYRING, 0);
            check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) as i64)?;
            if let Some(fd) = &self.ruleset {
                check(libc::syscall(
                    libc::SYS_landlock_restrict_self,
                    fd.as_raw_fd(),
                    0,
                ))?;
            }
            if !self.filter.is_empty() {
                let program = libc::sock_fprog {
                    len: self.filter.len() as u16,
                    filter: self.filter.as_ptr().cast_mut(),
                };
                check(
                    libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) as i64,
                )?;
            }
        }
        Ok(())
    }
}

fn check(result: i64) -> io::Result<()> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Numbers of one way to call the kernel.
struct Abi {
    arch: u32,
    /// add_key, request_key, keyctl. A ring can be reached by its number, whatever session one is in.
    keys: [u32; 3],
    socket: u32,
    /// i386 has one call for everything about sockets.
    socketcall: Option<u32>,
}

#[cfg(target_arch = "x86_64")]
const ABIS: &[Abi] = &[
    Abi {
        arch: 0xC000_003E,
        keys: [248, 249, 250],
        socket: 41,
        socketcall: None,
    },
    Abi {
        arch: 0x4000_0003,
        keys: [286, 287, 288],
        socket: 359,
        socketcall: Some(102),
    },
];
#[cfg(target_arch = "aarch64")]
const ABIS: &[Abi] = &[
    Abi {
        arch: 0xC000_00B7,
        keys: [217, 218, 219],
        socket: 198,
        socketcall: None,
    },
    Abi {
        arch: 0x4000_0028,
        keys: [309, 310, 311],
        socket: 281,
        socketcall: None,
    },
];
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const ABIS: &[Abi] = &[];

/// The same number everywhere. It can open sockets without the call.
const IO_URING_SETUP: u32 = 425;
/// Set in the numbers of the x32 calls, which come with the arch of plain 64-bit ones.
const X32: u32 = 0x4000_0000;

fn filter(no_unix: bool) -> Vec<libc::sock_filter> {
    if ABIS.is_empty() {
        return vec![];
    }
    let op = |code: u32, k: u32, jt: u8, jf: u8| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    // Offsets into struct seccomp_data; the low half of the first argument on a little-endian machine.
    let load = |at: u32| op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, at, 0, 0);
    let (number, arch, first) = (0, 4, 16);
    let ret = |k: u32| op(libc::BPF_RET | libc::BPF_K, k, 0, 0);
    let fail = |errno: i32| ret(libc::SECCOMP_RET_ERRNO | errno as u32);
    let equal = |k, jt, jf| op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, k, jt, jf);
    let mut out = vec![load(arch)];
    for abi in ABIS {
        let mut block = vec![load(number)];
        if abi.arch == 0xC000_003E {
            block.push(op(libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K, X32, 0, 1));
            block.push(fail(libc::ENOSYS));
        }
        for key in abi.keys {
            block.extend([equal(key, 0, 1), fail(libc::EPERM)]);
        }
        if no_unix {
            block.extend([equal(IO_URING_SETUP, 0, 1), fail(libc::EPERM)]);
            if let Some(call) = abi.socketcall {
                block.extend([equal(call, 0, 1), fail(libc::ENOSYS)]);
            }
            block.extend([
                equal(abi.socket, 0, 3),
                load(first),
                equal(libc::AF_UNIX as u32, 0, 1),
                fail(libc::EAFNOSUPPORT),
            ]);
        }
        block.push(ret(libc::SECCOMP_RET_ALLOW));
        out.push(equal(abi.arch, 0, block.len() as u8));
        out.extend(block);
    }
    out.push(fail(libc::ENOSYS));
    out
}
