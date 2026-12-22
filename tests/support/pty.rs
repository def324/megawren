//! Shared terminal harness for the CLI prompts and full-screen lifecycle tests.

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn terminal_flags(fd: i32) -> libc::tcflag_t {
    let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
    assert_eq!(unsafe { libc::tcgetattr(fd, attrs.as_mut_ptr()) }, 0);
    unsafe { attrs.assume_init() }.c_lflag & (libc::ECHO | libc::ICANON | libc::ISIG)
}

pub(super) struct Pty {
    master: File,
    observer: File,
    child: Child,
    confirmation: &'static str,
    pub(super) output: Vec<u8>,
}

impl Pty {
    pub(super) fn spawn(
        mut cmd: Command,
        size: Option<(u16, u16)>,
        confirmation: &'static str,
    ) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let mut size = size.map(|(rows, cols)| libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        });
        let size_ptr = size
            .as_mut()
            .map_or(std::ptr::null_mut(), std::ptr::from_mut);
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    size_ptr,
                )
            },
            0
        );
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        assert_ne!(terminal_flags(slave.as_raw_fd()) & libc::ECHO, 0);
        cmd.stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()));
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().unwrap();
        Self {
            master,
            observer: slave,
            child,
            confirmation,
            output: Vec::new(),
        }
    }

    // Return false on hangup, which can precede the exit status on macOS.
    pub(super) fn read_output(&mut self, timeout_ms: i32) -> bool {
        let mut poll = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, timeout_ms) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "{err}");
            return true;
        }
        if ready == 0 {
            return true;
        }
        if poll.revents & libc::POLLIN == 0 {
            return false;
        }
        let mut bytes = [0u8; 4096];
        match self.master.read(&mut bytes) {
            Ok(0) => false,
            Ok(n) => {
                self.output.extend_from_slice(&bytes[..n]);
                true
            }
            Err(err) if err.raw_os_error() == Some(libc::EIO) => false,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => true,
            Err(err) => panic!("Reading terminal output failed: {err}"),
        }
    }

    pub(super) fn until(&mut self, needle: &str) {
        self.until_before(needle, Instant::now() + Duration::from_secs(5));
    }

    fn until_before(&mut self, needle: &str, deadline: Instant) {
        while !String::from_utf8_lossy(&self.output).contains(needle) {
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for {needle}. Output: {}",
                String::from_utf8_lossy(&self.output)
            );
            assert!(self.read_output(100), "PTY closed before {needle}");
        }
    }

    pub(super) fn type_bytes(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }

    pub(super) fn signal(&self) {
        assert_eq!(unsafe { libc::kill(self.child.id() as _, libc::SIGINT) }, 0);
    }

    pub(super) fn finish(&mut self, code: i32) {
        // Instrumented children also write their LLVM profiles before exiting.
        let timeout = if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(3)
        };
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(code));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Terminal child did not exit with code {code} within {timeout:?}. Output: {}",
                String::from_utf8_lossy(&self.output)
            );
            if !self.read_output(20) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        // The child checks its terminal flags before exiting. Its last write
        // can still be queued when try_wait succeeds. The observer keeps the
        // slave open, so read through the confirmation within the same deadline.
        self.until_before(self.confirmation, deadline);
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        // Close the PTY before reaping: a macOS session leader can be waiting
        // for terminal teardown while the parent still holds the master open.
        if let Ok(null) = File::open("/dev/null") {
            drop(std::mem::replace(&mut self.master, null));
        }
        if let Ok(null) = File::open("/dev/null") {
            drop(std::mem::replace(&mut self.observer, null));
        }
        for _ in 0..20 {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn terminal_confirmation_can_still_be_buffered_after_exit() {
    use std::io::Seek;

    // Replay two reads with the child already reaped, independent of OS scheduling.
    let mut master = tempfile::tempfile().unwrap();
    master.write_all(&[b' '; 4096]).unwrap();
    master.write_all(b"Terminal restored").unwrap();
    master.rewind().unwrap();
    let mut child = Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    let mut p = Pty {
        observer: master.try_clone().unwrap(),
        confirmation: "Terminal restored",
        master,
        child,
        output: Vec::new(),
    };
    p.finish(0);
}
