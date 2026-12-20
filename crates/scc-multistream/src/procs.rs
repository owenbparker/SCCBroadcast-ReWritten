//! Port of apps/multistream/multistream/procs.py: starting MediaMTX and
//! FFmpeg without console windows, tied to the app: on Windows every child
//! goes in a job object that closes with the app, so a crash never leaves an
//! FFmpeg streaming (or MediaMTX holding port 1935).

#[cfg(windows)]
use crate::log::log;
use parking_lot::Mutex;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const NO_WINDOW: u32 = 0x0800_0000;

/// A running child (`subprocess.Popen`).
pub struct Proc {
    child: Mutex<Child>,
    pub pid: u32,
}

/// Where a child's output goes (`stdout=PIPE, stderr=STDOUT` / `stderr=PIPE`).
pub enum Output {
    /// stdout and stderr together, one pipe (MediaMTX).
    Merged,
    /// stdout and stderr each their own pipe (FFmpeg).
    Separate,
    /// neither read (the self-test's publisher): stderr shared with the app's
    Inherit,
}

pub struct Pipes {
    pub stdout: Option<Box<dyn Read + Send>>,
    pub stderr: Option<Box<dyn Read + Send>>,
}

fn hide(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// `popen(args, ...)`: hidden and tied to the app's lifetime.
pub fn popen(args: &[String], output: Output, cwd: Option<&Path>) -> io::Result<(std::sync::Arc<Proc>, Pipes)> {
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..]).stdin(Stdio::null());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    hide(&mut cmd);
    let mut merged: Option<os_pipe::PipeReader> = None;
    match output {
        Output::Merged => {
            let (r, w) = os_pipe::pipe()?;
            cmd.stdout(w.try_clone()?).stderr(w);
            merged = Some(r);
        }
        Output::Separate => {
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        Output::Inherit => {
            // (stdout not shared: as `--part` the app's stdout is its status line)
            cmd.stdout(Stdio::null());
        }
    }
    let spawned = cmd.spawn();
    // (the Command holds the pipe's writing ends: without dropping it the
    // reader never sees the end)
    drop(cmd);
    let mut child = spawned.map_err(|e| with_filename(e, &args[0]))?;
    tie_to_app(&child, &args[0]);
    let pipes = match merged {
        Some(r) => Pipes { stdout: Some(Box::new(r)), stderr: None },
        None => Pipes {
            stdout: child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            stderr: child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        },
    };
    let pid = child.id();
    Ok((std::sync::Arc::new(Proc { child: Mutex::new(child), pid }), pipes))
}

/// An OSError as Python words it: `[Errno 2] No such file or directory: 'ffmpeg'`.
pub fn with_filename(e: io::Error, filename: &str) -> io::Error {
    let msg = scc_shared::enginelink::py_oserror(&e);
    if e.raw_os_error().is_some() {
        io::Error::new(e.kind(), format!("{}: '{}'", msg, filename))
    } else {
        io::Error::new(e.kind(), msg)
    }
}

/// `str(e)` of an OSError.
pub fn os_error_str(e: &io::Error) -> String {
    if e.raw_os_error().is_some() {
        scc_shared::enginelink::py_oserror(e)
    } else {
        e.to_string()
    }
}

/// `type(e).__name__` of an OSError.
pub fn os_error_type(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::AlreadyExists => "FileExistsError",
        io::ErrorKind::TimedOut => "TimeoutError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        io::ErrorKind::NotADirectory => "NotADirectoryError",
        _ => "OSError",
    }
}

impl Proc {
    /// `proc.poll()`: the exit code once it has ended (minus the signal on
    /// POSIX when it was killed, like Python), else None.
    pub fn poll(&self) -> Option<i32> {
        match self.child.lock().try_wait() {
            Ok(Some(st)) => Some(code_of(st)),
            Ok(None) => None,
            Err(_) => Some(-1),
        }
    }

    pub fn returncode(&self) -> Option<i32> {
        self.poll()
    }

    /// `proc.terminate()`: SIGTERM on POSIX, TerminateProcess on Windows.
    fn terminate(&self) {
        #[cfg(unix)]
        {
            let mut c = self.child.lock();
            // (still running and not reaped: nobody else can reap it while the lock is held)
            if let Ok(None) = c.try_wait() {
                // SAFETY: kill(2) on our own child's pid, still running (not reaped).
                unsafe {
                    libc::kill(c.id() as libc::pid_t, libc::SIGTERM);
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.lock().kill();
        }
    }

    fn kill(&self) {
        let _ = self.child.lock().kill();
    }

    /// `proc.wait(timeout)`: true once it has ended.
    pub fn wait(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        loop {
            if self.poll().is_some() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn code_of(st: std::process::ExitStatus) -> i32 {
    if let Some(c) = st.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = st.signal() {
            return -s;
        }
    }
    -1
}

/// `stop(proc, timeout=3)`
pub fn stop(proc: Option<&Proc>) {
    stop_timeout(proc, Duration::from_secs(3));
}

pub fn stop_timeout(proc: Option<&Proc>, timeout: Duration) {
    let Some(p) = proc else { return };
    if p.poll().is_none() {
        p.terminate();
        if !p.wait(timeout) {
            p.kill();
            p.wait(timeout);
        }
    }
}

/// `run(args, timeout)`: a short command, hidden; (exit code, output).
/// `abort`: stops it early (the part is stopping), like a timeout.
pub fn run(args: &[String], timeout: Duration, abort: Option<&AtomicBool>) -> io::Result<(i32, String)> {
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    hide(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| with_filename(e, &args[0]))?;
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = so.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = se.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let end = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if Instant::now() >= end || abort.map(|a| a.load(Ordering::SeqCst)).unwrap_or(false) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = t1.join();
            let _ = t2.join();
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("Command '{:?}' timed out", args)));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = t1.join().unwrap_or_default();
    out.extend(t2.join().unwrap_or_default());
    Ok((code_of(status), String::from_utf8_lossy(&out).into_owned()))
}

// --- the job object (Windows) ------------------------------------------------

#[cfg(windows)]
mod job {
    use parking_lot::Mutex;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub enum Job {
        Unmade,
        Made(usize),
        Off,
    }

    pub static JOB: Mutex<Job> = Mutex::new(Job::Unmade);

    /// `_windows_job()`: a job that kills its processes when the app closes
    /// (its handle is never closed: it closes with the app).
    pub fn make() -> Result<usize, String> {
        // SAFETY: plain Win32 calls with valid arguments; the handle is kept for the app's life.
        unsafe {
            let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).map_err(|e| format!("CreateJobObject failed: {}", e))?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .map_err(|e| format!("SetInformationJobObject failed: {}", e))?;
            Ok(job.0 as usize)
        }
    }

    pub fn assign(job: usize, process: isize) -> Result<(), String> {
        // SAFETY: both handles are valid (the job is never closed; the child is alive).
        unsafe {
            AssignProcessToJobObject(HANDLE(job as *mut core::ffi::c_void), HANDLE(process as *mut core::ffi::c_void))
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(windows)]
fn tie_to_app(child: &Child, program: &str) {
    use std::os::windows::io::AsRawHandle;
    let mut j = job::JOB.lock();
    let result = match *j {
        job::Job::Off => return,
        job::Job::Made(h) => job::assign(h, child.as_raw_handle() as isize),
        job::Job::Unmade => match job::make() {
            Ok(h) => {
                *j = job::Job::Made(h);
                job::assign(h, child.as_raw_handle() as isize)
            }
            Err(e) => Err(e),
        },
    };
    if let Err(e) = result {
        // best effort: the app still stops them on a normal exit
        log(format!("Couldn't tie {} to the app ({})", program, e), "warn");
        *j = job::Job::Off;
    }
}

#[cfg(not(windows))]
fn tie_to_app(_child: &Child, _program: &str) {}
