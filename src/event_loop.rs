//! Single-threaded `poll(2)` loop with signal self-pipe and extra fds
//! (source stdout pipes now; script protocol stdin in Phase 6).

use std::io;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI32, Ordering};

static SIGNAL_PIPE_WR: AtomicI32 = AtomicI32::new(-1);
static SIGNAL_CAUGHT: AtomicI32 = AtomicI32::new(0);

extern "C" fn handle_signal(sig: libc::c_int) {
    SIGNAL_CAUGHT.store(sig, Ordering::Relaxed);
    let wr = SIGNAL_PIPE_WR.load(Ordering::Relaxed);
    if wr >= 0 {
        let byte: u8 = 1;
        unsafe {
            libc::write(wr, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

pub struct SignalPipe {
    rd: RawFd,
    wr: RawFd,
}

impl SignalPipe {
    pub fn install() -> io::Result<Self> {
        let mut fds = [0 as RawFd; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let [rd, wr] = fds;
        SIGNAL_CAUGHT.store(0, Ordering::Relaxed);
        SIGNAL_PIPE_WR.store(wr, Ordering::Release);

        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handle_signal as *const () as usize;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        }

        Ok(Self { rd, wr })
    }

    pub fn fd(&self) -> RawFd {
        self.rd
    }

    pub fn check(&self) -> bool {
        SIGNAL_CAUGHT.load(Ordering::Relaxed) != 0
    }

    pub fn drain_and_check(&self) -> bool {
        let mut buf = [0u8; 16];
        loop {
            let n = unsafe { libc::read(self.rd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                break;
            }
        }
        SIGNAL_CAUGHT.load(Ordering::Relaxed) != 0
    }
}

impl Drop for SignalPipe {
    fn drop(&mut self) {
        SIGNAL_PIPE_WR.store(-1, Ordering::Release);
        unsafe {
            libc::close(self.rd);
            libc::close(self.wr);
        }
    }
}

pub struct PollReady {
    pub wayland: bool,
    pub signal: bool,
    pub extra: bool,
}

/// Sleeps in `poll(2)` until Wayland, a signal, an extra fd or the timeout.
pub fn wait(
    wayland_fd: RawFd,
    signal_fd: RawFd,
    extra_fds: &[RawFd],
    timeout_ms: i32,
) -> io::Result<PollReady> {
    let mut fds = Vec::with_capacity(2 + extra_fds.len());
    fds.push(libc::pollfd {
        fd: wayland_fd,
        events: libc::POLLIN,
        revents: 0,
    });
    fds.push(libc::pollfd {
        fd: signal_fd,
        events: libc::POLLIN,
        revents: 0,
    });
    for &fd in extra_fds {
        fds.push(libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
    }

    let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(PollReady {
                wayland: false,
                signal: SIGNAL_CAUGHT.load(Ordering::Relaxed) != 0,
                extra: false,
            });
        }
        return Err(err);
    }
    if fds[0].revents & (libc::POLLERR | libc::POLLHUP) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "wayland display disconnected",
        ));
    }
    let extra = fds[2..].iter().any(|p| p.revents != 0);
    Ok(PollReady {
        wayland: fds[0].revents & libc::POLLIN != 0,
        signal: fds[1].revents & libc::POLLIN != 0,
        extra,
    })
}
