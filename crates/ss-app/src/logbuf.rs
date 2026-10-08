//! `tracing` writer that keeps the last lines in memory for the in-app log panel.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;

use parking_lot::Mutex;

const MAX_LINES: usize = 400;

#[derive(Clone, Default)]
pub struct LogBuffer(Arc<Mutex<(VecDeque<String>, u64)>>);

impl LogBuffer {
    /// Returns the lines and a generation counter (changes whenever lines are added).
    pub fn snapshot(&self) -> (Vec<String>, u64) {
        let g = self.0.lock();
        (g.0.iter().cloned().collect(), g.1)
    }

    pub fn generation(&self) -> u64 {
        self.0.lock().1
    }
}

pub struct LineWriter(LogBuffer, Vec<u8>);

impl Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.1.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.1);
        let _ = std::io::stderr().write_all(text.as_bytes());
        let mut g = (self.0).0.lock();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            g.0.push_back(line.to_string());
            if g.0.len() > MAX_LINES {
                g.0.pop_front();
            }
        }
        g.1 += 1;
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LineWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LineWriter(self.clone(), Vec::new())
    }
}
