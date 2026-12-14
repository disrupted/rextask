//! `rextask follow`: stream a task's output to stdout until it exits, then
//! exit with the task's status. This is what editors attach to.

use crate::plain::Plain;
use crate::rex::Rex;
use crate::state::Task;
use anyhow::{Result, bail};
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

pub fn follow(task: &Task, plain: bool, stream: bool) -> Result<i32> {
    let Some(block) = task.block_id.clone() else {
        bail!("task {} has no window", task.id)
    };
    let rex = Rex::for_session(&task.session_id);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(rex.wait(&block));
    });

    let mut out = std::io::stdout().lock();
    let mut tail = Tail {
        task,
        file: None,
        filter: plain.then(Plain::default),
        stream,
        buf: vec![0u8; 64 * 1024],
        pending: Vec::new(),
    };
    let mut ended: Option<(Option<String>, Instant)> = None;

    loop {
        let got = tail.drain(&mut out)?;
        if let Some(exit) = task.exit() {
            tail.finish(&mut out)?;
            return Ok(exit.code);
        }
        if ended.is_none() {
            ended = match rx.try_recv() {
                Ok(reply) => Some((reply?, Instant::now())),
                Err(_) => None,
            };
        }
        if let Some((rex_err, at)) = &ended
            && at.elapsed() > EXIT_GRACE
        {
            tail.finish(&mut out)?;
            let why = rex_err
                .as_deref()
                .map_or("its window was closed".into(), |e| format!("rex: {e}"));
            bail!("task {} ended without an exit status ({why})", task.id);
        }
        if !got {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}
