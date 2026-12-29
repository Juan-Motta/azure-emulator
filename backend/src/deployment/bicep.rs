use std::{
    env,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{io::AsyncReadExt, process::Command};

pub(super) async fn compile(
    path: &Path,
    cancel: Option<crate::Shutdown<'_>>,
) -> super::Result<Option<Vec<u8>>> {
    let input = std::path::absolute(path)?;
    let run = |compiler: &Path| {
        let mut cmd = Command::new(compiler);
        #[cfg(unix)]
        if cancel.is_some() {
            cmd.process_group(0);
        }
        cmd.arg("build")
            .arg(&input)
            .args(["--stdout", "--no-restore"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    };

    let binary = if cfg!(windows) { "bicep.exe" } else { "bicep" };
    let mut child = run(Path::new(binary))
        .or_else(|error| {
            if error.kind() == ErrorKind::NotFound {
                let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
                if let Some(dir) = env::var_os(home)
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                {
                    return run(&dir.join(".azure/bin").join(binary));
                }
            }
            Err(error)
        })
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => {
                "Bicep CLI not found. Install the official Bicep CLI and add it to PATH.".to_owned()
            }
            _ => format!("Cannot run Bicep CLI: {error}"),
        })?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let collect = async {
        // Drain both pipes before reaping the child so its group ID cannot be reused.
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        tokio::try_join!(out.read_to_end(&mut stdout), err.read_to_end(&mut stderr))?;
        child.wait().await
    };
    let status = if let Some(stop) = cancel {
        tokio::select! {
            biased;
            result = stop => {
                crate::testing::terminate(&mut child).await?;
                result?;
                return Ok(None);
            }
            status = collect => status?,
        }
    } else {
        collect.await?
    };

    let diagnostics = String::from_utf8_lossy(&stderr);
    if !status.success() {
        return Err(format!("Bicep build failed ({}): {}", status, diagnostics.trim()).into());
    }
    if !diagnostics.is_empty() {
        eprint!("{diagnostics}");
    }
    Ok(Some(stdout))
}
