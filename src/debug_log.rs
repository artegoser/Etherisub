use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

struct DebugLog {
    lines: mpsc::SyncSender<String>,
    started: Instant,
    heartbeat: AtomicU64,
}

static LOG: OnceLock<DebugLog> = OnceLock::new();

pub fn start() -> bool {
    if !cfg!(debug_assertions)
        && std::env::var_os("ETHERISUB_DEBUG").as_deref() != Some("1".as_ref())
    {
        return false;
    }
    match tempfile::Builder::new()
        .prefix("etherisub-debug-")
        .suffix(".log")
        .tempfile()
        .and_then(|log| log.keep().map_err(|error| error.error))
    {
        Ok((mut file, path)) => {
            let (lines, receive) = mpsc::sync_channel::<String>(256);
            let _ = LOG.set(DebugLog {
                lines,
                started: Instant::now(),
                heartbeat: AtomicU64::new(0),
            });
            std::thread::spawn(move || {
                for line in receive {
                    if file.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            eprintln!("Etherisub debug log: {}", path.display());
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic| {
                event("panic", format_args!("{panic}"));
                previous(panic);
            }));
            std::thread::spawn(watch_ui);
            true
        }
        Err(error) => {
            eprintln!("Could not write Etherisub debug log: {error}");
            false
        }
    }
}

pub fn event(name: &str, details: std::fmt::Arguments<'_>) {
    if let Some(log) = LOG.get() {
        let _ = log.lines.try_send(format!(
            "[{:>8.3}s {:?}] {name} {details}\n",
            log.started.elapsed().as_secs_f64(),
            std::thread::current().id(),
        ));
    }
}

pub fn pulse() {
    if let Some(log) = LOG.get() {
        log.heartbeat.store(
            log.started.elapsed().as_millis() as u64 + 1,
            Ordering::Relaxed,
        );
    }
}

fn watch_ui() {
    let Some(log) = LOG.get() else { return };
    let mut stalled = false;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let last = log.heartbeat.load(Ordering::Relaxed);
        let delay = log.started.elapsed().as_millis() as u64 + 1 - last;
        if delay >= 3_500 && !stalled {
            event("ui.stalled", format_args!("no UI heartbeat for {delay}ms"));
            stalled = true;
        } else if delay < 1_500 && stalled {
            event("ui.resumed", format_args!("heartbeat restored"));
            stalled = false;
        }
    }
}
