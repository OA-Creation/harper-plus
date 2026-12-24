//! Keeps a second copy of the app from starting. macOS may start one at login next to the launch
//! agent, and each copy would check text and save its own settings over the other's.
use std::{
    fs::{self, File, TryLockError},
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

/// Restarting Harper starts the new process before the old one has exited.
pub const RESTART_GRACE: Duration = Duration::from_secs(10);

/// Holds the lock until the process ends, however it ends. Child processes do not inherit it.
#[derive(Debug)]
pub struct InstanceLock(#[allow(dead_code)] File);

/// Returns nothing if another copy still holds the lock in `folder` after `grace`.
pub fn acquire(folder: &Path, grace: Duration) -> io::Result<Option<InstanceLock>> {
    fs::create_dir_all(folder)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join("instance.lock"))?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(InstanceLock(file))),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) if start.elapsed() >= grace => return Ok(None),
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process that a parallel test is just starting holds the lock too, until it runs its program.
    const FREED: Duration = Duration::from_secs(60);

    #[test]
    fn a_second_copy_is_refused_while_the_first_runs() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("not-created-yet");
        let first = acquire(&folder, Duration::ZERO).unwrap();
        assert!(first.is_some());
        assert!(acquire(&folder, Duration::ZERO).unwrap().is_none());
        drop(first);
        assert!(acquire(&folder, FREED).unwrap().is_some());
    }

    #[test]
    fn a_restarted_copy_waits_for_the_old_one_to_exit() {
        let folder = tempfile::tempdir().unwrap();
        let old = acquire(folder.path(), Duration::ZERO).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(200));
                drop(old);
            });
            let new = acquire(folder.path(), FREED).unwrap();
            assert!(new.is_some());
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_child_process_does_not_keep_the_lock() {
        let folder = tempfile::tempdir().unwrap();
        let first = acquire(folder.path(), Duration::ZERO).unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("600")
            .spawn()
            .unwrap();
        drop(first);
        let second = acquire(folder.path(), FREED).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(second.is_some());
    }
}
