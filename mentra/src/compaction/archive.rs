//! Optional host archive of the source tree. The summarizer never needs a
//! destination when the runtime owns the source and the store policy.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use tokio::io::{AsyncWriteExt, BufWriter};

use crate::{AgentTranscript, error::RuntimeError};

pub(crate) async fn archive_transcript(
    transcript: &AgentTranscript,
    directory: Option<&Path>,
    keep: Option<usize>,
) -> Result<Option<PathBuf>, RuntimeError> {
    let Some(dir) = directory.filter(|_| keep != Some(0)) else {
        return Ok(None);
    };
    let path = write_snapshot(transcript, dir).await?;
    if let Some(keep) = keep {
        let _ = cleanup_old_transcripts(dir, keep).await;
    }
    Ok(Some(path))
}

async fn write_snapshot(transcript: &AgentTranscript, dir: &Path) -> Result<PathBuf, RuntimeError> {
    use RuntimeError::FailedToPersistTranscript as io_error;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("{timestamp}-{}-{id}.jsonl", std::process::id()));
    let pending = path.with_extension("tmp");
    tokio::fs::create_dir_all(dir).await.map_err(io_error)?;
    let file = tokio::fs::File::create_new(&pending)
        .await
        .map_err(io_error)?;
    let result = async {
        let mut writer = BufWriter::new(file);
        let mut line = Vec::new();
        for item in transcript.items().iter().chain(transcript.archived()) {
            line.clear();
            serde_json::to_writer(&mut line, item)
                .map_err(RuntimeError::FailedToSerializeTranscript)?;
            line.push(b'\n');
            writer.write_all(&line).await.map_err(io_error)?;
        }
        writer.flush().await.map_err(io_error)?;
        drop(writer);
        tokio::fs::rename(&pending, &path).await.map_err(io_error)?;
        Ok(path)
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(pending).await;
    }
    result
}

/// Recognize current snapshot names and the original timestamp-only format.
/// Other JSONL logs can coexist in a caller-supplied directory.
fn snapshot_key(path: &Path) -> Option<(u128, u32, u64)> {
    if path.extension()? != "jsonl" {
        return None;
    }
    let mut fields = path.file_stem()?.to_str()?.split('-');
    let timestamp = fields.next()?.parse().ok()?;
    let Some(pid) = fields.next() else {
        return Some((timestamp, 0, 0));
    };
    let pid = pid.parse().ok()?;
    let sequence = fields.next()?.parse().ok()?;
    fields
        .next()
        .is_none()
        .then_some((timestamp, pid, sequence))
}

pub(crate) async fn cleanup_old_transcripts(dir: &Path, keep: usize) -> Result<(), RuntimeError> {
    let mut read_dir = tokio::fs::read_dir(dir)
        .await
        .map_err(RuntimeError::FailedToPersistTranscript)?;
    let mut files = Vec::new();
    while let Some(entry) = read_dir
        .next_entry()
        .await
        .map_err(RuntimeError::FailedToPersistTranscript)?
    {
        let path = entry.path();
        if let Some(key) = snapshot_key(&path) {
            files.push((key, path));
        }
    }
    if files.len() > keep {
        files.sort_unstable_by_key(|(key, _)| *key);
        for (_, path) in files.iter().take(files.len() - keep) {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
    Ok(())
}
