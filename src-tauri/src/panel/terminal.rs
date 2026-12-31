use std::{path::Path, process::Stdio, time::Duration};

use tokio::{io::AsyncReadExt, process::Command};

use crate::ai::tools::resolve_within;

const MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[tauri::command]
pub async fn panel_terminal_run(command: String, workspace: String) -> Result<String, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("Enter a command".into());
    }
    let root = Path::new(&workspace)
        .canonicalize()
        .map_err(|error| format!("Could not open workspace: {error}"))?;
    let working_directory = resolve_within(&root, ".")?;

    let mut command = if cfg!(windows) {
        let mut process = Command::new("powershell.exe");
        process
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(
                // The same UTF-8 handshake the agent's terminal uses: PowerShell
                // 5.1 writes a redirected pipe in the console code page, which is
                // not UTF-8, so every non-ASCII byte was decoded as U+FFFD.
                "[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; \
                 $OutputEncoding = [Console]::OutputEncoding; \
                 $global:LASTEXITCODE = $null; {command}; $commandSucceeded = $?; \
                 if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}; \
                 if ($commandSucceeded) {{ exit 0 }} else {{ exit 1 }}"
            ));
        process
    } else {
        let mut process = Command::new("sh");
        process.arg("-c").arg(command);
        process
    };
    command
        .current_dir(&working_directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // The panel reads the output, so the shell needs no console of its own, and
    // a packaged build has none to give it.
    crate::child::hide_console_async(&mut command);
    // On Unix the shell leads its own process group so a timeout can stop the
    // children it started, not only the shell itself.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start the shell: {error}"))?;
    // Taken before `child` moves into the collector: the pid is what lets a
    // timeout reach the command's whole process tree.
    let pid = child.id();

    let stdout = child.stdout.take().ok_or("Could not capture stdout")?;
    let stderr = child.stderr.take().ok_or("Could not capture stderr")?;
    let collect = async {
        let mut stdout_bytes = Vec::new();
        let mut stderr_bytes = Vec::new();
        let mut stdout = stdout.take(MAX_OUTPUT_BYTES as u64);
        let mut stderr = stderr.take(MAX_OUTPUT_BYTES as u64);
        let stdout_read = stdout.read_to_end(&mut stdout_bytes);
        let stderr_read = stderr.read_to_end(&mut stderr_bytes);
        let (stdout_result, stderr_result) = tokio::join!(stdout_read, stderr_read);
        stdout_result.map_err(|error| format!("Could not read stdout: {error}"))?;
        stderr_result.map_err(|error| format!("Could not read stderr: {error}"))?;
        let mut output = stdout_bytes;
        if !output.is_empty() && !stderr_bytes.is_empty() {
            output.push(b'\n');
        }
        output.extend(stderr_bytes);
        let status = child
            .wait()
            .await
            .map_err(|error| format!("Could not wait for command: {error}"))?;
        Ok::<_, String>((output, status))
    };
    let (output, status) = match tokio::time::timeout(Duration::from_secs(120), collect).await {
        Ok(result) => result?,
        Err(_) => {
            if let Some(pid) = pid {
                let _ = tokio::task::spawn_blocking(move || {
                    crate::ai::tools::process::kill_tree(pid)
                })
                .await;
            }
            return Err("Command timed out after 120 seconds".into());
        }
    };
    let truncated = output.len() >= MAX_OUTPUT_BYTES;
    let output = String::from_utf8_lossy(&output);
    let suffix = if truncated {
        "\n[Output truncated]"
    } else {
        ""
    };
    Ok(format!(
        "Exit code: {}\n{}{}",
        status.code().unwrap_or(-1),
        output,
        suffix
    ))
}
