//! Safe cross-platform single-instance lock and authenticated loopback IPC.

use parking_lot::Mutex;
use rand::RngCore as _;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use subtle::ConstantTimeEq as _;

/// Exclusive lock file name inside the application data directory.
pub const INSTANCE_LOCK_FILE: &str = "instance.lock";
/// Loopback IPC endpoint metadata file name inside the application data directory.
pub const INSTANCE_IPC_FILE: &str = "instance.ipc";

const IPC_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const IPC_IO_TIMEOUT: Duration = Duration::from_millis(500);
const SECONDARY_RETRY_ATTEMPTS: usize = 20;
const SECONDARY_RETRY_DELAY: Duration = Duration::from_millis(50);

/// Commands forwarded from a secondary launch or installer to the running primary instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceCommand {
    /// Bring the existing instance's main window to the foreground (or reopen it from tray).
    Activate,
    /// Gracefully flush state, remove the tray icon, and quit the running instance.
    Quit,
}

impl InstanceCommand {
    fn as_wire(self) -> &'static str {
        match self {
            Self::Activate => "ACTIVATE",
            Self::Quit => "QUIT",
        }
    }
}

/// Result of attempting to acquire the primary single-instance lock.
pub enum InstanceAcquire {
    /// This process holds the exclusive lock and should run the GUI application.
    Primary {
        guard: SingleInstanceGuard,
        rx: flume::Receiver<InstanceCommand>,
    },
    /// Another instance is running and acknowledged an `Activate` command.
    SecondaryNotified,
    /// Another instance holds the lock, but its IPC server did not respond in time.
    SecondaryBusy,
}

#[derive(Debug, Serialize, Deserialize)]
struct InstanceIpcInfo {
    port: u16,
    token: String,
    pid: u32,
}

struct IpcRuntime {
    ipc_path: PathBuf,
    token: String,
    listen_addr: SocketAddr,
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Guard holding the OS-level exclusive instance lock and loopback IPC listener thread.
pub struct SingleInstanceGuard {
    ipc_state: Mutex<Option<IpcRuntime>>,
    _lock_file: File,
}

impl SingleInstanceGuard {
    /// Acquires the single-instance lock in `data_dir` or notifies the already-running instance.
    ///
    /// # Errors
    /// Returns an error if `data_dir` cannot be prepared, contains symlinks at lock/IPC paths,
    /// or fails locking/binding due to an unrecoverable I/O error.
    pub fn acquire(data_dir: &Path) -> Result<InstanceAcquire, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("failed to create data dir {}: {e}", data_dir.display()))?;

        let lock_path = data_dir.join(INSTANCE_LOCK_FILE);
        let ipc_path = data_dir.join(INSTANCE_IPC_FILE);
        ensure_not_symlink(&lock_path)?;
        ensure_not_symlink(&ipc_path)?;

        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("failed to open {}: {e}", lock_path.display()))?;

        match lock_file.try_lock() {
            Ok(()) => Self::init_primary(lock_file, data_dir, ipc_path),
            Err(TryLockError::WouldBlock) => {
                for attempt in 0..SECONDARY_RETRY_ATTEMPTS {
                    if let Ok(true) =
                        send_command_to_running_instance(data_dir, InstanceCommand::Activate)
                    {
                        return Ok(InstanceAcquire::SecondaryNotified);
                    }
                    if lock_file.try_lock().is_ok() {
                        return Self::init_primary(lock_file, data_dir, ipc_path);
                    }
                    if attempt + 1 < SECONDARY_RETRY_ATTEMPTS {
                        thread::sleep(SECONDARY_RETRY_DELAY);
                    }
                }
                Ok(InstanceAcquire::SecondaryBusy)
            }
            Err(TryLockError::Error(err)) => {
                if let Ok(true) =
                    send_command_to_running_instance(data_dir, InstanceCommand::Activate)
                {
                    return Ok(InstanceAcquire::SecondaryNotified);
                }
                Err(format!("failed to lock {}: {err}", lock_path.display()))
            }
        }
    }

    fn init_primary(
        lock_file: File,
        data_dir: &Path,
        ipc_path: PathBuf,
    ) -> Result<InstanceAcquire, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| format!("failed to bind single-instance loopback listener: {e}"))?;
        let listen_addr = listener
            .local_addr()
            .map_err(|e| format!("failed to read listener address: {e}"))?;

        let mut token_bytes = [0u8; 32];
        OsRng.fill_bytes(&mut token_bytes);
        let token = hex::encode(token_bytes);

        let info = InstanceIpcInfo {
            port: listen_addr.port(),
            token: token.clone(),
            pid: std::process::id(),
        };
        write_ipc_info_atomic(data_dir, &ipc_path, &info)?;

        let (tx, rx) = flume::unbounded();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = stop_flag.clone();
        let thread_token = token.clone();
        let handle = thread::Builder::new()
            .name("ds-single-instance-ipc".to_owned())
            .spawn(move || run_ipc_accept_loop(listener, thread_token, thread_stop, tx))
            .map_err(|e| format!("failed to spawn single-instance IPC thread: {e}"))?;

        Ok(InstanceAcquire::Primary {
            guard: Self {
                ipc_state: Mutex::new(Some(IpcRuntime {
                    ipc_path,
                    token,
                    listen_addr,
                    stop_flag,
                    thread: Some(handle),
                })),
                _lock_file: lock_file,
            },
            rx,
        })
    }

    /// Stops the IPC listener thread and removes `instance.ipc` if owned by this guard.
    ///
    /// Safe to call multiple times; subsequent calls are no-ops.
    pub fn stop_ipc(&self) {
        let Some(mut rt) = self.ipc_state.lock().take() else {
            return;
        };
        rt.stop_flag.store(true, Ordering::Release);
        if !is_symlink(&rt.ipc_path)
            && let Ok(raw) = std::fs::read_to_string(&rt.ipc_path)
            && let Ok(info) = serde_json::from_str::<InstanceIpcInfo>(&raw)
            && bool::from(info.token.as_bytes().ct_eq(rt.token.as_bytes()))
        {
            let _ = std::fs::remove_file(&rt.ipc_path);
        }
        let _ = TcpStream::connect_timeout(&rt.listen_addr, Duration::from_millis(150));
        if let Some(handle) = rt.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.stop_ipc();
    }
}

/// Sends `cmd` to an already-running instance described by `data_dir/instance.ipc`.
///
/// Returns `Ok(true)` if the running instance accepted and acknowledged the command,
/// `Ok(false)` if no valid IPC endpoint is reachable or it rejected the command.
pub fn send_command_to_running_instance(
    data_dir: &Path,
    cmd: InstanceCommand,
) -> Result<bool, String> {
    let ipc_path = data_dir.join(INSTANCE_IPC_FILE);
    ensure_not_symlink(&ipc_path)?;
    let raw = match std::fs::read_to_string(&ipc_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("failed to read {}: {err}", ipc_path.display())),
    };
    let info: InstanceIpcInfo = match serde_json::from_str(&raw) {
        Ok(info) => info,
        Err(_) => return Ok(false),
    };
    if info.port == 0 || info.token.is_empty() {
        return Ok(false);
    }

    let addr = SocketAddr::from(([127, 0, 0, 1], info.port));
    let mut stream = match TcpStream::connect_timeout(&addr, IPC_CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(_) => return Ok(false),
    };
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

    let payload = format!("{} {}\n", info.token, cmd.as_wire());
    if stream.write_all(payload.as_bytes()).is_err() || stream.flush().is_err() {
        return Ok(false);
    }

    let mut resp = String::new();
    let mut reader = BufReader::new(stream).take(64);
    if reader.read_line(&mut resp).is_err() {
        return Ok(false);
    }
    Ok(resp.trim() == "OK")
}

fn ensure_not_symlink(path: &Path) -> Result<(), String> {
    if is_symlink(path) {
        return Err(format!("refusing symlink path {}", path.display()));
    }
    Ok(())
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

fn write_ipc_info_atomic(
    data_dir: &Path,
    ipc_path: &Path,
    info: &InstanceIpcInfo,
) -> Result<(), String> {
    let payload =
        serde_json::to_vec(info).map_err(|e| format!("failed to encode IPC info: {e}"))?;
    let tmp_path = data_dir.join(format!("instance.ipc.tmp.{}", std::process::id()));
    ensure_not_symlink(&tmp_path)?;

    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }

    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(&payload)
        .and_then(|()| file.flush())
        .map_err(|e| format!("failed to write {}: {e}", tmp_path.display()))?;
    drop(file);

    if let Err(first_err) = std::fs::rename(&tmp_path, ipc_path) {
        let _ = std::fs::remove_file(ipc_path);
        if let Err(second_err) = std::fs::rename(&tmp_path, ipc_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!(
                "failed to install {}: {first_err}; {second_err}",
                ipc_path.display()
            ));
        }
    }
    Ok(())
}

fn run_ipc_accept_loop(
    listener: TcpListener,
    expected_token: String,
    stop_flag: Arc<AtomicBool>,
    tx: flume::Sender<InstanceCommand>,
) {
    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                handle_ipc_client(stream, &expected_token, &tx);
            }
            Err(_) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn handle_ipc_client(
    mut stream: TcpStream,
    expected_token: &str,
    tx: &flume::Sender<InstanceCommand>,
) {
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

    let mut line = String::new();
    let mut reader = BufReader::new(&mut stream).take(256);
    if reader.read_line(&mut line).is_err() {
        return;
    }

    let Some((token, cmd_raw)) = line.trim().split_once(' ') else {
        return;
    };
    let token_valid: bool = token.as_bytes().ct_eq(expected_token.as_bytes()).into();
    if !token_valid {
        return;
    }

    let cmd = match cmd_raw.trim() {
        "ACTIVATE" => InstanceCommand::Activate,
        "QUIT" => InstanceCommand::Quit,
        _ => return,
    };

    if tx.send(cmd).is_ok() {
        let _ = stream.write_all(b"OK\n");
        let _ = stream.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn primary_accepts_secondary_activate_and_quit_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let InstanceAcquire::Primary { guard, rx } =
            SingleInstanceGuard::acquire(tmp.path()).unwrap()
        else {
            panic!("first acquire must be Primary");
        };

        assert!(matches!(
            SingleInstanceGuard::acquire(tmp.path()).unwrap(),
            InstanceAcquire::SecondaryNotified
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            InstanceCommand::Activate
        );

        assert!(send_command_to_running_instance(tmp.path(), InstanceCommand::Quit).unwrap());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            InstanceCommand::Quit
        );

        drop(guard);
        assert!(!tmp.path().join(INSTANCE_IPC_FILE).exists());
    }

    #[test]
    fn wrong_token_is_rejected_without_emitting_command() {
        let tmp = tempfile::tempdir().unwrap();
        let InstanceAcquire::Primary { guard, rx } =
            SingleInstanceGuard::acquire(tmp.path()).unwrap()
        else {
            panic!("first acquire must be Primary");
        };

        let raw = std::fs::read_to_string(tmp.path().join(INSTANCE_IPC_FILE)).unwrap();
        let info: InstanceIpcInfo = serde_json::from_str(&raw).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", info.port)).unwrap();
        stream.write_all(b"wrong-token ACTIVATE\n").unwrap();
        stream.flush().unwrap();

        let mut resp = String::new();
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.read_to_string(&mut resp);
        assert_ne!(resp.trim(), "OK");
        assert!(rx.try_recv().is_err());

        drop(guard);
    }

    #[test]
    fn stale_ipc_file_with_unlocked_lock_recovers_as_primary() {
        let tmp = tempfile::tempdir().unwrap();
        let stale = InstanceIpcInfo {
            port: 1,
            token: "stale-token".to_owned(),
            pid: 999_999,
        };
        std::fs::write(
            tmp.path().join(INSTANCE_IPC_FILE),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();

        let InstanceAcquire::Primary { guard, rx } =
            SingleInstanceGuard::acquire(tmp.path()).unwrap()
        else {
            panic!("stale ipc without lock must acquire Primary");
        };

        assert!(send_command_to_running_instance(tmp.path(), InstanceCommand::Activate).unwrap());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            InstanceCommand::Activate
        );

        drop(guard);
    }

    #[test]
    fn dropping_guard_allows_new_primary_acquire() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let InstanceAcquire::Primary { guard, .. } =
                SingleInstanceGuard::acquire(tmp.path()).unwrap()
            else {
                panic!("first acquire must be Primary");
            };
            drop(guard);
        }

        let InstanceAcquire::Primary { guard, rx } =
            SingleInstanceGuard::acquire(tmp.path()).unwrap()
        else {
            panic!("re-acquire after drop must be Primary");
        };
        assert!(send_command_to_running_instance(tmp.path(), InstanceCommand::Activate).unwrap());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            InstanceCommand::Activate
        );
        drop(guard);
    }

    #[test]
    fn concurrent_race_produces_single_primary_and_notifies_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir1 = tmp.path().to_path_buf();
        let dir2 = tmp.path().to_path_buf();
        let barrier = Arc::new(Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier;

        let t1 = thread::spawn(move || {
            b1.wait();
            SingleInstanceGuard::acquire(&dir1).unwrap()
        });
        let t2 = thread::spawn(move || {
            b2.wait();
            SingleInstanceGuard::acquire(&dir2).unwrap()
        });

        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();

        let (primary_guard, primary_rx, secondary) = match (r1, r2) {
            (InstanceAcquire::Primary { guard, rx }, other) => (guard, rx, other),
            (other, InstanceAcquire::Primary { guard, rx }) => (guard, rx, other),
            _ => panic!("expected exactly one Primary and one Secondary"),
        };

        assert!(matches!(secondary, InstanceAcquire::SecondaryNotified));
        assert_eq!(
            primary_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            InstanceCommand::Activate
        );
        drop(primary_guard);
    }
}
