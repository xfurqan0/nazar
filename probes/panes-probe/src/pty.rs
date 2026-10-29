//! One pseudo-terminal per pane: `portable-pty` on ConPTY, the bytes out over one Tauri
//! `Channel`, a coalescing sender in between, and every child in one job object.
//!
//! ```text
//!   ConPTY ──read 64 KiB──▶ reader thread ──append──▶ buffer ──▶ sender thread ──Raw──▶ Channel
//!                                                      (at most one send per FRAME)
//! ```
//!
//! **Coalescing.** A send costs an IPC message, so a flood that arrives as thousands of small
//! reads must not become thousands of messages. The sender sends at once when the line has
//! been quiet for a frame — a keystroke's echo is not delayed — and otherwise waits for the
//! frame to pass and sends everything that has gathered meanwhile, so under a flood there are
//! at most `1 s / FRAME` messages a second, each as large as the flood makes it.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Value, json};
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::procs::{self, Job};

/// The longest a read waits to be sent while the line is busy.
const FRAME: Duration = Duration::from_millis(8);

#[derive(Default)]
struct Stats {
    bytes: AtomicU64,
    reads: AtomicU64,
    sends: AtomicU64,
    max_send: AtomicU64,
    first_output_us: AtomicU64,
    echo: Mutex<Echo>,
}

#[derive(Default)]
struct Echo {
    /// When the last write went in, until the next read answers it.
    pending: Option<Instant>,
    samples_us: Vec<u64>,
}

struct Term {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    pid: Option<u32>,
    stats: Arc<Stats>,
}

#[derive(Default)]
pub struct Ptys {
    terms: Mutex<HashMap<u32, Arc<Term>>>,
    next: AtomicU32,
    pub job: Mutex<Option<Job>>,
    pub spawn_log: Mutex<Vec<Value>>,
}

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Ptys {
    pub fn open(
        &self,
        shell: Option<String>,
        cwd: &str,
        cols: u16,
        rows: u16,
        channel: Channel<InvokeResponseBody>,
    ) -> Result<Value, String> {
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = native_pty_system().openpty(size).map_err(err)?;

        // pwsh when it is installed, cmd otherwise; the program is a setting in the product.
        let candidates: Vec<String> = match shell {
            Some(program) => vec![program],
            None => vec!["pwsh.exe".into(), "cmd.exe".into()],
        };
        let mut spawned = None;
        let mut failures = Vec::new();
        for program in &candidates {
            let mut command = CommandBuilder::new(program);
            if program.starts_with("pwsh") {
                command.arg("-NoLogo");
            }
            command.cwd(cwd);
            let before = Instant::now();
            match pair.slave.spawn_command(command) {
                Ok(child) => {
                    spawned = Some((program.clone(), child, before, Instant::now()));
                    break;
                }
                Err(error) => failures.push(format!("{program}: {error}")),
            }
        }
        let Some((program, child, before, after)) = spawned else {
            return Err(format!("no shell could be started: {failures:?}"));
        };
        let pid = child.process_id();

        // The job. `as_raw_handle` is the process handle portable-pty got back from
        // CreateProcessW, so no second OpenProcess is needed and the pid cannot have been
        // reused in between.
        let (assigned_us, assign_error, swept) = {
            let mut slot = self.job.lock().map_err(err)?;
            if slot.is_none() {
                *slot = Some(Job::kill_on_close()?);
            }
            let job = slot.as_ref().expect("just created");
            let assigned = match child.as_raw_handle() {
                Some(handle) => job
                    .assign_handle(handle)
                    .map(|()| after.elapsed().as_micros() as u64),
                None => Err("portable-pty exposed no process handle".into()),
            };
            // The race: CreateProcessW returns a running process, not a suspended one, and
            // portable-pty offers no way to ask for CREATE_SUSPENDED or a job attribute. Any
            // process the shell started before the assignment above is outside the job. The
            // sweep finds such processes by parent id and assigns them; it is bounded, not
            // closed, and the count says whether it ever had anything to do.
            let mut swept = Vec::new();
            if let Some(root) = pid {
                let all = procs::snapshot();
                for entry in procs::descendants(root, &all) {
                    if job.contains(entry.pid) == Some(false) {
                        swept.push(json!({
                            "pid": entry.pid,
                            "exe": entry.exe,
                            "assigned": job.assign_pid(entry.pid).is_ok(),
                        }));
                    }
                }
            }
            match assigned {
                Ok(us) => (Some(us), None, swept),
                Err(error) => (None, Some(error), swept),
            }
        };
        drop(pair.slave);

        let reader = pair.master.try_clone_reader().map_err(err)?;
        let writer = pair.master.take_writer().map_err(err)?;
        let stats = Arc::new(Stats::default());
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;

        start_pump(reader, channel, Arc::clone(&stats), before);

        let term = Arc::new(Term {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            pid,
            stats,
        });
        self.terms.lock().map_err(err)?.insert(id, term);

        let record = json!({
            "id": id,
            "program": program,
            "pid": pid,
            "cwd": cwd,
            "spawnUs": (after - before).as_micros() as u64,
            "spawnToAssignUs": assigned_us,
            "assignError": assign_error,
            "sweptDescendants": swept,
        });
        self.spawn_log.lock().map_err(err)?.push(record.clone());
        Ok(record)
    }

    fn term(&self, id: u32) -> Result<Arc<Term>, String> {
        self.terms
            .lock()
            .map_err(err)?
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("no terminal {id}"))
    }

    pub fn write(&self, id: u32, data: &str) -> Result<(), String> {
        let term = self.term(id)?;
        if let Ok(mut echo) = term.stats.echo.lock() {
            echo.pending = Some(Instant::now());
        }
        let mut writer = term.writer.lock().map_err(err)?;
        writer.write_all(data.as_bytes()).map_err(err)?;
        writer.flush().map_err(err)
    }

    pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<(), String> {
        let term = self.term(id)?;
        let master = term.master.lock().map_err(err)?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(err)
    }

    pub fn close(&self, id: u32) -> Result<(), String> {
        let term = self
            .terms
            .lock()
            .map_err(err)?
            .remove(&id)
            .ok_or_else(|| format!("no terminal {id}"))?;
        term.child.lock().map_err(err)?.kill().map_err(err)
    }

    pub fn stats(&self, id: u32, reset_echo: bool) -> Result<Value, String> {
        let term = self.term(id)?;
        let s = &term.stats;
        let mut echo = s.echo.lock().map_err(err)?;
        let samples = echo.samples_us.clone();
        if reset_echo {
            echo.samples_us.clear();
            echo.pending = None;
        }
        Ok(json!({
            "pid": term.pid,
            "bytes": s.bytes.load(Ordering::Relaxed),
            "reads": s.reads.load(Ordering::Relaxed),
            "sends": s.sends.load(Ordering::Relaxed),
            "maxSend": s.max_send.load(Ordering::Relaxed),
            "firstOutputMs": s.first_output_us.load(Ordering::Relaxed) as f64 / 1000.0,
            "echoSamplesUs": samples,
        }))
    }
}

/// The reader and the coalescing sender for one terminal.
fn start_pump(
    mut reader: Box<dyn Read + Send>,
    channel: Channel<InvokeResponseBody>,
    stats: Arc<Stats>,
    spawned_at: Instant,
) {
    let shared = Arc::new((Mutex::new(Vec::<u8>::new()), Condvar::new()));
    let closed = Arc::new(AtomicBool::new(false));

    {
        let shared = Arc::clone(&shared);
        let closed = Arc::clone(&closed);
        let stats = Arc::clone(&stats);
        std::thread::spawn(move || {
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let n = match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if stats.reads.fetch_add(1, Ordering::Relaxed) == 0 {
                    stats
                        .first_output_us
                        .store(spawned_at.elapsed().as_micros() as u64, Ordering::Relaxed);
                }
                stats.bytes.fetch_add(n as u64, Ordering::Relaxed);
                if let Ok(mut echo) = stats.echo.lock() {
                    if let Some(at) = echo.pending.take() {
                        echo.samples_us.push(at.elapsed().as_micros() as u64);
                    }
                }
                let (lock, ready) = &*shared;
                if let Ok(mut pending) = lock.lock() {
                    pending.extend_from_slice(&buffer[..n]);
                }
                ready.notify_one();
            }
            closed.store(true, Ordering::Release);
            shared.1.notify_one();
        });
    }

    std::thread::spawn(move || {
        let (lock, ready) = &*shared;
        let mut last_send = Instant::now() - FRAME;
        loop {
            {
                let Ok(mut pending) = lock.lock() else { return };
                while pending.is_empty() && !closed.load(Ordering::Acquire) {
                    pending = match ready.wait(pending) {
                        Ok(guard) => guard,
                        Err(_) => return,
                    };
                }
                if pending.is_empty() {
                    return;
                }
            }
            let since = last_send.elapsed();
            if since < FRAME {
                std::thread::sleep(FRAME - since);
            }
            let batch = match lock.lock() {
                Ok(mut pending) => std::mem::take(&mut *pending),
                Err(_) => return,
            };
            let len = batch.len() as u64;
            if channel.send(InvokeResponseBody::Raw(batch)).is_err() {
                return;
            }
            last_send = Instant::now();
            stats.sends.fetch_add(1, Ordering::Relaxed);
            stats.max_send.fetch_max(len, Ordering::Relaxed);
        }
    });
}
