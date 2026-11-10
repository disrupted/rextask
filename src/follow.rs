//! `rextask follow`: stream a task's output to stdout until it exits, then
//! exit with the task's status. This is what editors attach to.

use crate::plain::Plain;
use crate::rex::Rex;
use crate::state::Task;
use anyhow::Result;
use std::fs::File;
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long to wait for `exit.json` after Rex says the program ended.
const EXIT_GRACE: Duration = Duration::from_millis(500);

struct Tail<'a> {
    task: &'a Task,
    file: Option<File>,
    filter: Option<Plain>,
    stream: bool,
    buf: Vec<u8>,
    pending: Vec<u8>,
}

impl Tail<'_> {
    /// Copy whatever was appended to the log; returns whether anything was read.
    fn drain(&mut self, out: &mut impl Write) -> Result<bool> {
        if self.file.is_none() {
            self.file = File::open(self.task.log_path()).ok();
        }
        let Some(f) = self.file.as_mut() else {
            return Ok(false);
        };
        let mut got = false;
        loop {
            let n = f.read(&mut self.buf)?;
            if n == 0 {
                break;
            }
            got = true;
            if !self.stream {
                continue;
            }
            match &mut self.filter {
                Some(filter) => {
                    filter.feed(&self.buf[..n], &mut self.pending);
                    out.write_all(&self.pending)?;
                    self.pending.clear();
                }
                None => out.write_all(&self.buf[..n])?,
            }
        }
        out.flush()?;
        Ok(got)
    }

    fn finish(&mut self, out: &mut impl Write) -> Result<()> {
        self.drain(out)?;
        if let (Some(filter), true) = (&mut self.filter, self.stream) {
            filter.finish(&mut self.pending);
            out.write_all(&self.pending)?;
            out.flush()?;
        }
        Ok(())
    }
}

pub fn follow(rex: Option<Rex>, task: &Task, plain: bool, stream: bool) -> Result<i32> {
    let (tx, rx) = mpsc::channel();
    if let (Some(rex), Some(block)) = (rex, task.block_id.clone()) {
        std::thread::spawn(move || {
            let _ = tx.send(rex.wait(&block).unwrap_or(1));
        });
    }

    let mut out = std::io::stdout().lock();
    let mut tail = Tail {
        task,
        file: None,
        filter: plain.then(Plain::default),
        stream,
        buf: vec![0u8; 64 * 1024],
        pending: Vec::new(),
    };
    let mut rex_exit: Option<(i32, Instant)> = None;

    loop {
        let got = tail.drain(&mut out)?;
        let code = match task.exit() {
            Some(exit) => Some(exit.code),
            None => {
                if rex_exit.is_none() {
                    rex_exit = rx.try_recv().ok().map(|c| (c, Instant::now()));
                }
                // The block ended without exec recording a status (e.g. closed).
                rex_exit
                    .filter(|(_, at)| at.elapsed() > EXIT_GRACE)
                    .map(|(c, _)| c)
            }
        };
        if let Some(code) = code {
            tail.finish(&mut out)?;
            return Ok(code);
        }
        if !got {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}
