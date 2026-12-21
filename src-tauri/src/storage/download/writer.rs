//! 256KB-chunked part-file writer (T 1.5).
//!
//! Network chunks arrive at whatever size TCP hands over (a few KiB
//! each) — memory stays bounded by accumulating them into a buffer and
//! flushing the `.part` in fixed-size chunk writes (256KB by default).
//! Two properties fall out and are asserted by the downloader's
//! evidence suite:
//!
//! * every write that reaches the file is at most `chunk_size` bytes —
//!   the "256KB chunk" data-flow step of the architecture overview;
//! * write sizes are deterministic (full chunks plus a final partial),
//!   which makes `DiskWriteStats` an exact, assertable record of what
//!   hit the disk.
//!
//! The buffer only ever holds a *tail* of the stream (< `chunk_size`
//! plus the current network chunk), so memory per download stays
//! bounded no matter the transfer size.
//!
//! One caveat drives the completion API below: a `tokio::fs::File`
//! write resolves when the blocking pool *takes* the buffer, not
//! when the write syscall lands on disk. Downstream state that must
//! be observable the moment a call returns (the `.part` prefix a
//! retry's `Range` resumes from) therefore needs the production-sink
//! `sync_data` barrier after the buffered tail is drained (LED-004).

use std::io;
use std::mem;

use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;

/// What the writer did to the file — surfaced through
/// [`super::DownloadOutcome`] so tests assert write granularity and the
/// T 1.8 pipeline could surface it as telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiskWriteStats {
    /// Number of write operations performed.
    pub write_count: u64,
    /// Largest single write, in bytes (≤ the configured chunk size).
    pub max_write_size: u64,
    /// Total bytes written to the file.
    pub bytes_written: u64,
}

/// Wraps a file (or any writer) so only fixed-size chunk writes reach
/// it. Generic over the writer so unit tests can drive a recording
/// sink instead of a real file.
pub(crate) struct ChunkedWriter<W> {
    /// The wrapped sink (the part file in production).
    inner: W,
    /// Target size of each flush (256KB by default).
    chunk_size: usize,
    /// Buffered tail of the stream — always < `chunk_size` between
    /// calls after the flush loop runs.
    buffer: Vec<u8>,
    /// Running record of what hit the sink.
    pub stats: DiskWriteStats,
}

impl<W: AsyncWrite + Unpin> ChunkedWriter<W> {
    /// Wraps `inner` for chunked writing at `chunk_size`.
    pub(crate) fn new(inner: W, chunk_size: usize) -> Self {
        Self {
            inner,
            chunk_size,
            buffer: Vec::new(),
            stats: DiskWriteStats::default(),
        }
    }

    /// Buffers incoming network bytes and flushes full chunks. A single
    /// network chunk larger than `chunk_size` is simply split across
    /// several writes — the invariant is "no write exceeds
    /// `chunk_size`", not "one write per network chunk".
    pub(crate) async fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
        self.buffer.extend_from_slice(data);
        while self.buffer.len() >= self.chunk_size {
            // `split_off` keeps [..chunk_size] in `head` and returns
            // the tail — one allocation per chunk, no per-byte moves.
            let mut head = mem::take(&mut self.buffer);
            self.buffer = head.split_off(self.chunk_size);
            self.write_one(&head).await?;
        }
        Ok(())
    }

    /// Writes the buffered tail (if any) — called when a candidate
    /// fails (so its received prefix stays durable for the next
    /// candidate's `Range` resume) and when the stream completes.
    pub(crate) async fn flush_partial(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let tail = mem::take(&mut self.buffer);
        self.write_one(&tail).await
    }

    /// Unwraps the sink, for the caller's `sync_all`/lifetime needs.
    pub(crate) fn into_inner(self) -> W {
        self.inner
    }

    /// One recorded write of at most `chunk_size` bytes.
    async fn write_one(&mut self, data: &[u8]) -> io::Result<()> {
        debug_assert!(
            !data.is_empty() && data.len() <= self.chunk_size,
            "chunked write sizes are bounded by chunk_size"
        );
        self.stats.write_count += 1;
        self.stats.max_write_size = self.stats.max_write_size.max(data.len() as u64);
        self.stats.bytes_written += data.len() as u64;
        self.inner.write_all(data).await
    }
}

impl ChunkedWriter<tokio::fs::File> {
    /// Completion barrier for the production sink (LED-004).
    ///
    /// `tokio::fs::File` resolves a `write`/`write_all` when the
    /// blocking pool *takes* the buffer — the syscall happens later,
    /// and under load the gap widens from microseconds to
    /// milliseconds. A candidate failure that returned inside that
    /// gap left the `.part` one full chunk short on disk (262144
    /// observed vs 300000 received in the field): the detached pool
    /// task landed the tail afterwards, so any observer (and the
    /// retry's own `Range` basis) read a prefix that then changed.
    /// `sync_data` first waits for the in-flight write to complete,
    /// then flushes the data — when it returns, everything this
    /// writer wrote is on disk.
    pub(crate) async fn sync_data(&mut self) -> io::Result<()> {
        self.inner.sync_data().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::Context;
    use std::task::Poll;

    /// A sink that records the size of every write it accepts. Writing
    /// to a `Cursor` would test nothing about granularity — writes
    /// always succeed at any size — so the sink asserts the invariant
    /// itself.
    #[derive(Default)]
    struct RecordingSink {
        sizes: Vec<usize>,
    }

    impl AsyncWrite for RecordingSink {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.sizes.push(buf.len());
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    async fn write_sizes(writes: &[usize], chunk_size: usize) -> Vec<usize> {
        let mut writer = ChunkedWriter::new(RecordingSink::default(), chunk_size);
        for len in writes {
            let data = vec![0u8; *len];
            writer.write_bytes(&data).await.expect("write_bytes");
        }
        writer.flush_partial().await.expect("flush_partial");
        let RecordingSink { sizes } = writer.into_inner();
        sizes
    }

    #[tokio::test]
    async fn writes_land_in_chunk_size_units() {
        // One 700_000-byte network burst through a 256KB chunker:
        // 262144 + 262144 + 175712.
        let sizes = write_sizes(&[700_000], 256 * 1024).await;
        assert_eq!(sizes, vec![262_144, 262_144, 175_712]);
    }

    #[tokio::test]
    async fn small_network_chunks_accumulate_into_full_chunks() {
        // 64 × 16KB network chunks = 1MiB exactly: four full chunks,
        // and the final flush has nothing left to write.
        let sizes = write_sizes(&[16 * 1024; 64], 256 * 1024).await;
        assert_eq!(sizes, vec![262_144; 4]);
    }

    #[tokio::test]
    async fn exactly_one_chunk_writes_once() {
        let sizes = write_sizes(&[31, 262_113], 256 * 1024).await;
        assert_eq!(sizes, vec![262_144]);
    }

    #[tokio::test]
    async fn stats_mirror_the_write_sequence() {
        let mut writer = ChunkedWriter::new(RecordingSink::default(), 256 * 1024);
        let data = vec![0u8; 700_000];
        writer.write_bytes(&data).await.expect("write_bytes");
        writer.flush_partial().await.expect("flush_partial");
        assert_eq!(writer.stats.write_count, 3);
        assert_eq!(writer.stats.max_write_size, 262_144);
        assert_eq!(writer.stats.bytes_written, 700_000);
    }

    #[tokio::test]
    async fn an_empty_stream_writes_nothing() {
        let mut writer = ChunkedWriter::new(RecordingSink::default(), 256 * 1024);
        writer.write_bytes(&[]).await.expect("write_bytes");
        writer.flush_partial().await.expect("flush_partial");
        let RecordingSink { sizes } = writer.into_inner();
        assert!(sizes.is_empty());
    }
}
