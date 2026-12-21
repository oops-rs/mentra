//! Bidirectional child transport for persistent protocol clients.
use super::{
    BoundedChild, BoundedCommand, OsString, Stdio, io, kill_tree_and_reap, missing_pipe,
    read_capped,
};
use tokio::process::{ChildStdin, ChildStdout};

/// The small environment baseline used by interactive host-owned processes.
///
/// `BoundedCommand` itself always starts from an empty environment and callers
/// choose which names to add. MCP stdio uses this shared baseline so its bare
/// command lookup and ordinary language runtimes keep working without
/// receiving ambient credentials or shell state.
#[cfg(not(windows))]
const BASELINE_ENVIRONMENT: &[&str] = &["PATH", "HOME", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL"];

#[cfg(windows)]
const BASELINE_ENVIRONMENT: &[&str] = &["PATH", "PATHEXT", "SystemRoot", "COMSPEC", "TEMP", "TMP"];

pub(crate) fn baseline_environment() -> Vec<(OsString, OsString)> {
    BASELINE_ENVIRONMENT
        .iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (OsString::from(name), value)))
        .collect()
}

impl BoundedChild {
    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub(crate) fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Terminates the process group and waits briefly for the direct child.
    pub(crate) async fn terminate(&mut self) -> io::Result<()> {
        if self.armed {
            kill_tree_and_reap(&mut self.child, self.group).await?;
            self.armed = false;
        }
        self.abort_stderr_reader();
        Ok(())
    }

    /// Whether the stderr reader is still installed for this child.
    ///
    /// Only exposed to crate tests: the observable contract is that a server
    /// cannot block on a full stderr pipe, not the task representation.
    #[cfg(test)]
    pub(crate) fn drains_stderr(&self) -> bool {
        self.stderr_task.is_some()
    }
}

impl BoundedCommand {
    /// Starts an interactive process with piped stdin/stdout and a bounded
    /// stderr drain. This is crate-internal because the public primitive's
    /// contract is the one-shot [`run`](Self::run) operation; protocol clients
    /// own their request deadlines separately.
    pub(crate) fn spawn_piped(&self) -> io::Result<BoundedChild> {
        let child = self.spawn_with_stdio(Stdio::piped(), Stdio::piped(), Stdio::piped())?;
        let mut child = BoundedChild::new(child);
        let stderr = child
            .child
            .stderr
            .take()
            .ok_or_else(|| missing_pipe("stderr"))?;
        child.stderr_task = Some(tokio::spawn(read_capped(stderr, self.max_stderr_bytes)));
        Ok(child)
    }
}
