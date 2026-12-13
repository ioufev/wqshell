use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static LOG_FILE: OnceLock<Mutex<Option<File>>> = OnceLock::new();

pub fn init(directory: &Path) {
    let file = (|| {
        std::fs::create_dir_all(directory).ok()?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join("wqshell.log"))
            .ok()
    })();
    let path = directory.join("wqshell.log");
    if file.is_none() {
        eprintln!("wqshell: cannot open log file {}", path.display());
    }
    let _ = LOG_FILE.set(Mutex::new(file));
    std::panic::set_hook(Box::new(|info| {
        let message = format!(
            "panic at {}: {}",
            info.location()
                .map(|location| location.to_string())
                .unwrap_or_else(|| "unknown location".into()),
            info.payload()
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| info.payload().downcast_ref::<&str>().copied())
                .map(str::to_owned)
                .unwrap_or_else(|| "non-string panic payload".into())
        );
        write("ERROR", "panic", &message);
        eprintln!("wqshell: {message}");
    }));
    info("app", format!("logging initialized: {}", path.display()));
}

pub fn info(target: &str, message: impl std::fmt::Display) {
    write("INFO", target, &message.to_string());
}

pub fn debug(target: &str, message: impl std::fmt::Display) {
    write("DEBUG", target, &message.to_string());
}

pub fn warn(target: &str, message: impl std::fmt::Display) {
    write("WARN", target, &message.to_string());
    eprintln!("wqshell: {message}");
}

pub fn error(target: &str, message: impl std::fmt::Display) {
    write("ERROR", target, &message.to_string());
    eprintln!("wqshell: {message}");
}

fn write(level: &str, target: &str, message: &str) {
    let Some(log_file) = LOG_FILE.get() else {
        return;
    };
    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let Ok(mut file) = log_file.lock() else {
        return;
    };
    let Some(file) = file.as_mut() else {
        return;
    };
    let _ = writeln!(file, "{timestamp} {level:5} [{target}] {message}");
    let _ = file.flush();
}
