use crate::{Result, Shutdown, storage};
use axum::{
    Extension, Router,
    http::{StatusCode, request::Parts},
};
use std::{
    ffi::OsString,
    io::{self, IsTerminal},
    num::NonZeroUsize,
    process::{ExitCode, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::process::Command;

#[derive(Clone)]
struct Failures(Arc<AtomicUsize>);

pub fn fail_first(app: Router, count: Option<NonZeroUsize>) -> Router {
    match count {
        Some(n) => app.layer(Extension(Failures(Arc::new(AtomicUsize::new(n.get()))))),
        None => app,
    }
}

pub fn check_failure(parts: &Parts) -> storage::Result<()> {
    if let Some(counter) = parts.extensions.get::<Failures>()
        && counter
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
    {
        return Err(storage::Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ServerBusy",
        ));
    }
    Ok(())
}

pub async fn run(
    args: &[OsString],
    endpoints: String,
    serving: impl Future<Output = io::Result<()>>,
    stop: Shutdown<'_>,
) -> Result<ExitCode> {
    let mut command = Command::new(&args[0]);
    if io::stdin().is_terminal() {
        command.stdin(Stdio::null());
    }
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .args(&args[1..])
        .env("AZEMU_ENDPOINTS", endpoints)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Cannot start test command: {e}"))?;
    let result = tokio::select! {
        biased;
        result = stop => result,
        result = serving => result,
        status = wait_command(&mut child) => {
            return Ok(status?.code().and_then(|n| u8::try_from(n).ok())
                .map(ExitCode::from).unwrap_or(ExitCode::FAILURE));
        }
    };
    terminate(&mut child).await?;
    result?;
    Ok(ExitCode::FAILURE)
}

async fn wait_command(child: &mut tokio::process::Child) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    {
        use rustix::process::{WaitId, WaitIdOptions as Options, waitid};
        use tokio::signal::unix::{SignalKind, signal};

        // Subscribe before checking for exit. NOWAIT keeps the group ID reserved
        // until we stop any workers still holding the command's pipes open.
        let mut changed = signal(SignalKind::child())?;
        let group = group_id(child)?;
        let options = Options::EXITED | Options::NOHANG | Options::NOWAIT;
        while rustix::io::retry_on_intr(|| waitid(WaitId::Pid(group), options))?.is_none() {
            changed.recv().await;
        }
        match kill_group(group) {
            // Darwin returns EPERM when only the unreaped leader remains.
            #[cfg(target_vendor = "apple")]
            Err(rustix::io::Errno::PERM) => {}
            result => result?,
        }
    }
    child.wait().await
}

#[cfg(unix)]
fn group_id(child: &tokio::process::Child) -> io::Result<rustix::process::Pid> {
    use rustix::process::Pid;
    child
        .id()
        .and_then(|id| Pid::from_raw(id as i32))
        .filter(|pid| *pid != Pid::INIT)
        .ok_or_else(|| io::Error::other("invalid child process group"))
}

#[cfg(unix)]
fn kill_group(group: rustix::process::Pid) -> rustix::io::Result<()> {
    use rustix::process::{Signal, kill_process_group};
    match kill_process_group(group, Signal::KILL) {
        Err(rustix::io::Errno::SRCH) => Ok(()),
        result => result,
    }
}

pub(crate) async fn terminate(child: &mut tokio::process::Child) -> io::Result<()> {
    #[cfg(unix)]
    kill_group(group_id(child)?)?;
    #[cfg(not(unix))]
    child.start_kill()?;
    child.wait().await?;
    Ok(())
}
