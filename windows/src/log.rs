//! Messages about what the app is doing and what went wrong: shown in the window's log and
//! appended to %APPDATA%\Paneport\receiver.log (the app has no console).

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

/// How many lines the window keeps.
const KEPT_LINES: usize = 200;

static LINES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Logs a line; use the `log!` macro.
pub fn write(line: String) {
    let stamped = format!("{} {line}", time_of_day());
    if let Some(path) = crate::config::Config::folder().map(|folder| folder.join("receiver.log")) {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{stamped}");
        }
    }
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    if lines.len() == KEPT_LINES {
        lines.pop_front();
    }
    lines.push_back(stamped);
}

/// The most recent lines, oldest first.
pub fn recent() -> Vec<String> {
    LINES.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
}

/// UTC hours:minutes:seconds, enough to line up events.
fn time_of_day() -> String {
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

/// `log!("{name}: couldn't …: {e}")`, like `println!`.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::write(format!($($arg)*))
    };
}
