use std::error::Error;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[repr(u8)]
enum Phase {
    Recording = 0,
    StopRequested,
    Processing,
}

#[derive(Default)]
pub struct State {
    phase: AtomicU8,
    pub level: AtomicU32,
}

impl State {
    pub fn should_stop(&self) -> bool {
        self.phase.load(Ordering::Acquire) != Phase::Recording as u8
    }

    fn request_stop(&self) -> bool {
        // A late shortcut must never move Processing back to StopRequested.
        self.phase
            .compare_exchange(
                Phase::Recording as u8,
                Phase::StopRequested as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .unwrap_or_else(|phase| phase)
            != Phase::Processing as u8
    }

    pub fn begin_processing(&self) {
        self.phase.store(Phase::Processing as u8, Ordering::Release);
    }

    pub fn is_processing(&self) -> bool {
        self.phase.load(Ordering::Acquire) == Phase::Processing as u8
    }
}

/// Owns a recording through transcription. The lock, not the socket's existence,
/// decides ownership, so a crashed process cannot leave a stale active session.
pub struct Session {
    _lock: File,
    socket: PathBuf,
    state: Arc<State>,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Session {
    /// A second invocation only notifies the owner; it never opens the microphone
    /// or loads a model, including while the owner is starting or transcribing.
    pub fn start_or_notify() -> Result<Option<Self>, Box<dyn Error>> {
        let directory = dirs::runtime_dir()
            .ok_or("XDG_RUNTIME_DIR is required for dictation shortcut control")?
            .join("dictation");
        Self::in_directory(&directory)
    }

    fn in_directory(directory: &Path) -> Result<Option<Self>, Box<dyn Error>> {
        match fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(directory.join("session.lock"))?;
        let socket = directory.join("session.sock");
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                notify(&socket)?;
                return Ok(None);
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }

        // Only the lock owner may remove a socket left by a crashed process.
        match fs::remove_file(&socket) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let listener = UnixListener::bind(&socket)?;
        let mut session = Self {
            _lock: lock,
            socket,
            state: Arc::new(State::default()),
            shutdown: Arc::new(AtomicBool::new(false)),
            worker: None,
        };
        listener.set_nonblocking(true)?;
        let state = session.state.clone();
        let shutdown = session.shutdown.clone();
        session.worker = Some(
            thread::Builder::new()
                .name("dictation-control".into())
                .spawn(move || {
                    while !shutdown.load(Ordering::Acquire) {
                        match listener.accept() {
                            Ok((mut client, _)) => {
                                let response = if state.request_stop() {
                                    b"stopping\n".as_slice()
                                } else {
                                    b"busy\n".as_slice()
                                };
                                let _ = client.set_write_timeout(Some(Duration::from_millis(250)));
                                let _ = client.write_all(response);
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(10));
                            }
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                            Err(error) => {
                                eprintln!("Dictation shortcut control failed: {error}");
                                // Do not leave an uncontrollable recording running.
                                state.request_stop();
                                break;
                            }
                        }
                    }
                })?,
        );
        Ok(Some(session))
    }

    pub fn state(&self) -> Arc<State> {
        self.state.clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        // Keep the lock file: unlinking it could allow two different locked inodes.
        let _ = fs::remove_file(&self.socket);
    }
}

fn notify(socket: &Path) -> Result<(), Box<dyn Error>> {
    // The first invocation might hold the lock but not have bound its socket yet.
    let deadline = Instant::now() + Duration::from_secs(2);
    let client = loop {
        match UnixStream::connect(socket) {
            Ok(client) => break client,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                return Err(format!("could not notify the active dictation: {error}").into());
            }
        }
    };
    client.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut response = String::new();
    client.take(32).read_to_string(&mut response)?;
    match response.as_str() {
        "stopping\n" => eprintln!("Finishing the current recording."),
        "busy\n" => eprintln!("Dictation is already transcribing; no new recording started."),
        _ => return Err("unexpected response from the active dictation".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_requests_cannot_revert_processing() {
        let state = State::default();
        assert!(!state.should_stop());
        assert!(state.request_stop());
        assert!(state.should_stop());
        assert!(state.request_stop());
        state.begin_processing();
        assert!(!state.request_stop());
        assert!(state.is_processing());
    }

    struct TestDirectory(PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "dictation-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn second_invocation_stops_owner_and_processing_blocks_new_recordings() {
        let directory = TestDirectory::new();
        let owner = Session::in_directory(&directory.0).unwrap().unwrap();
        assert!(!owner.state.should_stop());
        assert!(Session::in_directory(&directory.0).unwrap().is_none());
        assert!(owner.state.should_stop());
        owner.state.begin_processing();
        assert!(Session::in_directory(&directory.0).unwrap().is_none());
        assert!(owner.state.is_processing());
        drop(owner);
        assert!(!directory.0.join("session.sock").exists());
        assert!(Session::in_directory(&directory.0).unwrap().is_some());
    }

    #[test]
    fn stale_socket_is_recovered_when_no_owner_holds_lock() {
        let directory = TestDirectory::new();
        drop(UnixListener::bind(directory.0.join("session.sock")).unwrap());
        let owner = Session::in_directory(&directory.0).unwrap().unwrap();
        assert!(Session::in_directory(&directory.0).unwrap().is_none());
        assert!(owner.state.should_stop());
    }

    #[test]
    fn simultaneous_invocations_choose_one_owner() {
        let directory = TestDirectory::new();
        let barrier = Arc::new(std::sync::Barrier::new(5));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let path = directory.0.clone();
                let barrier = barrier.clone();
                thread::spawn(move || {
                    barrier.wait();
                    let session = Session::in_directory(&path).unwrap();
                    // Hold the winner until every contender has notified it.
                    barrier.wait();
                    session
                })
            })
            .collect();
        barrier.wait();
        barrier.wait();
        let owners: Vec<_> = workers
            .into_iter()
            .filter_map(|worker| worker.join().unwrap())
            .collect();
        assert_eq!(owners.len(), 1);
        assert!(owners[0].state.should_stop());
    }

    #[test]
    fn separate_process_can_be_stopped_and_its_crashed_session_recovered() {
        use std::process::{Command, Stdio};
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let directory = TestDirectory::new();
        let mut child = Child(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "session::tests::process_owner_fixture",
                    "--exact",
                    "--ignored",
                ])
                .env("DICTATION_TEST_SESSION_DIR", &directory.0)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        for marker in ["ready", "processing"] {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !directory.0.join(marker).exists() {
                assert!(
                    child.0.try_wait().unwrap().is_none(),
                    "owner exited before {marker}"
                );
                assert!(Instant::now() < deadline, "owner never reached {marker}");
                thread::sleep(Duration::from_millis(5));
            }
            assert!(Session::in_directory(&directory.0).unwrap().is_none());
        }
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        // SIGKILL skips Drop: both the socket and lock file still exist.
        assert!(directory.0.join("session.sock").exists());
        assert!(Session::in_directory(&directory.0).unwrap().is_some());
    }

    #[test]
    #[ignore = "subprocess fixture for session integration tests; no microphone or model"]
    fn process_owner_fixture() {
        let directory = PathBuf::from(std::env::var_os("DICTATION_TEST_SESSION_DIR").unwrap());
        let session = Session::in_directory(&directory).unwrap().unwrap();
        fs::write(directory.join("ready"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session.state.should_stop() {
            assert!(Instant::now() < deadline, "owner was never stopped");
            thread::sleep(Duration::from_millis(5));
        }
        session.state.begin_processing();
        fs::write(directory.join("processing"), "").unwrap();
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
}
