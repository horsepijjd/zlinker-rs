use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
    Off,
}

pub struct Settings {
    level: Level,
    console: bool,
    chat: bool,
    file: Option<PathBuf>,
    rotate_bytes: u64,
    rotate_seconds: u64,
    keep_files: usize,
    keep_days: u64,
    compress: bool,
    gzip_program: Option<PathBuf>,
}

impl Settings {
    pub fn new(monitor: bool) -> Self {
        Self {
            level: if monitor { Level::Debug } else { Level::Info },
            console: true,
            chat: false,
            file: None,
            rotate_bytes: 10 * 1024 * 1024,
            rotate_seconds: 86400,
            keep_files: 10,
            keep_days: 30,
            compress: true,
            gzip_program: None,
        }
    }

    pub fn read(&mut self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        for line in fs::read_to_string(path)?.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or("expected logging key=value")?;
            let value = value.trim();
            match key.trim() {
                "level" => {
                    self.level = match value.to_ascii_lowercase().as_str() {
                        "debug" => Level::Debug,
                        "info" => Level::Info,
                        "warn" => Level::Warn,
                        "error" => Level::Error,
                        "off" => Level::Off,
                        _ => {
                            return Err(
                                "logging level must be debug, info, warn, error or off".into()
                            )
                        }
                    }
                }
                "console" => self.console = value.parse()?,
                "chat" => self.chat = value.parse()?,
                "file" => self.file = (!value.is_empty()).then(|| path.with_file_name(value)),
                "rotate_bytes" => self.rotate_bytes = value.parse()?,
                "rotate_seconds" => self.rotate_seconds = value.parse()?,
                "keep_files" => self.keep_files = value.parse()?,
                "keep_days" => self.keep_days = value.parse()?,
                "compress" => self.compress = value.parse()?,
                "gzip_program" if !value.is_empty() => {
                    let program = Path::new(value);
                    self.gzip_program = Some(if program.components().count() > 1 {
                        path.with_file_name(value)
                    } else {
                        program.into()
                    });
                }
                _ => return Err(format!("unknown logging setting {key}").into()),
            }
        }
        Ok(())
    }
}

struct Logger {
    level: Level,
    chat: bool,
    control: bool,
    sender: Option<SyncSender<(String, bool)>>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

pub struct Worker(Option<(SyncSender<()>, std::thread::JoinHandle<()>)>);

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.0.take() {
            let _ = stop.send(());
            let _ = thread.join();
        }
    }
}

pub fn start(settings: Settings, control: bool) -> io::Result<Worker> {
    let level = settings.level;
    let chat = settings.chat;
    let mut sender = None;
    let mut worker = None;
    if level != Level::Off && (settings.console || settings.file.is_some()) {
        let mut archive = settings
            .file
            .as_ref()
            .map(|path| Archive::open(path))
            .transpose()?;
        let (tx, rx) = sync_channel::<(String, bool)>(1024);
        let (stop, stopping) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("logging".into())
            .spawn(move || {
                let mut last_cleanup = 0;
                loop {
                    let result = rx.recv_timeout(Duration::from_secs(1));
                    let now = timestamp().as_secs();
                    if now.saturating_sub(last_cleanup) >= 60 {
                        if let Some(log) = &archive {
                            report(log.prune(&settings, now));
                        }
                        last_cleanup = now;
                    }
                    let mut write = |(line, traffic): (String, bool)| {
                        if settings.console && !(traffic && control) {
                            let _ = writeln!(io::stderr().lock(), "{line}");
                        }
                        if let Some(log) = &mut archive {
                            report(log.write(&settings, now, &line));
                        }
                    };
                    match result {
                        Ok(line) => write(line),
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => (),
                    }
                    if stopping.try_recv().is_ok() {
                        rx.try_iter().for_each(write);
                        return;
                    }
                }
            })?;
        sender = Some(tx);
        worker = Some((stop, thread));
    }
    let _ = LOGGER.set(Logger {
        level,
        chat,
        control,
        sender,
    });
    Ok(Worker(worker))
}

pub fn event(level: Level, message: fmt::Arguments<'_>) {
    enqueue(level, message, false);
}

pub fn traffic(message: fmt::Arguments<'_>) {
    if LOGGER.get().map_or(false, |logger| logger.control) {
        let _ = writeln!(io::stderr().lock(), "{message}");
    }
    enqueue(Level::Debug, message, true);
}

fn enqueue(level: Level, message: fmt::Arguments<'_>, traffic: bool) {
    if let Some(logger) = LOGGER.get() {
        if level < logger.level {
            return;
        }
        if let Some(sender) = &logger.sender {
            let time = timestamp();
            let message = message.to_string().replace(char::is_control, " ");
            let _ = sender.try_send((
                format!(
                    "{}.{:03} [{level:?}] {message}",
                    time.as_secs(),
                    time.subsec_millis()
                ),
                traffic,
            ));
        }
    }
}

pub fn chat(message: fmt::Arguments<'_>) {
    if LOGGER.get().map_or(false, |logger| logger.chat) {
        event(Level::Info, message);
    }
}

fn timestamp() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn report(result: io::Result<()>) {
    if let Err(error) = result {
        let _ = writeln!(io::stderr().lock(), "ZLinker logging: {error}");
    }
}

struct Archive {
    path: PathBuf,
    prefix: String,
    file: Option<File>,
    size: u64,
    modified: u64,
}

impl Archive {
    fn open(path: &Path) -> io::Result<Self> {
        let name = path.file_name().and_then(|s| s.to_str()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "logging file needs a name")
        })?;
        fs::create_dir_all(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let meta = file.metadata()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .unwrap_or_else(timestamp)
            .as_secs();
        Ok(Self {
            path: path.into(),
            prefix: format!("{name}."),
            file: Some(file),
            size: meta.len(),
            modified,
        })
    }

    fn write(&mut self, settings: &Settings, now: u64, line: &str) -> io::Result<()> {
        let size = line.len() as u64 + 1;
        if self.size != 0
            && ((settings.rotate_seconds != 0
                && now / settings.rotate_seconds > self.modified / settings.rotate_seconds)
                || (settings.rotate_bytes != 0
                    && self.size.saturating_add(size) > settings.rotate_bytes))
        {
            report(self.rotate(settings, now));
        }
        if self.file.is_none() {
            *self = Self::open(&self.path)?;
        }
        writeln!(self.file.as_mut().unwrap(), "{line}")?;
        self.size += size;
        self.modified = now;
        Ok(())
    }

    fn rotate(&mut self, settings: &Settings, now: u64) -> io::Result<()> {
        let mut index = 0;
        let path = loop {
            let path = self
                .path
                .with_file_name(format!("{}{now}.{index}", self.prefix));
            if !path.exists() && !path.with_extension(format!("{index}.gz")).exists() {
                break path;
            }
            index += 1;
        };
        self.file.take();
        fs::rename(&self.path, &path)?;
        *self = Self::open(&self.path)?;
        if settings.compress {
            report(compress(&path, settings.gzip_program.as_deref()));
        }
        self.prune(settings, now)
    }

    fn prune(&self, settings: &Settings, now: u64) -> io::Result<()> {
        if settings.keep_days == 0 && settings.keep_files == 0 {
            return Ok(());
        }
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut archives = Vec::new();
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix(&self.prefix)) else {
                continue;
            };
            let Some((time, index)) = suffix.strip_suffix(".gz").unwrap_or(suffix).split_once('.')
            else {
                continue;
            };
            let (Ok(time), Ok(index)) = (time.parse::<u64>(), index.parse::<u64>()) else {
                continue;
            };
            if entry.file_type()?.is_file() {
                archives.push((time, index, entry.path()));
            }
        }
        archives.sort_unstable_by(|a, b| b.cmp(a));
        for (i, (time, _, path)) in archives.into_iter().enumerate() {
            let old = settings.keep_days != 0
                && now.saturating_sub(time) >= settings.keep_days.saturating_mul(86400);
            if old || settings.keep_files != 0 && i >= settings.keep_files {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}

fn compress(path: &Path, program: Option<&Path>) -> io::Result<()> {
    let name = path.file_name().unwrap().to_string_lossy();
    let temporary = path.with_file_name(format!("{name}.gz.part"));
    let output = path.with_file_name(format!("{name}.gz"));
    let input = File::open(path)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let mut command = if let Some(program) = program {
        let mut command = Command::new(program);
        command.arg("-c");
        command
    } else if cfg!(windows) {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", concat!(
            "$ErrorActionPreference='Stop'; ",
            "$inputStream=[Console]::OpenStandardInput(); ",
            "$gzip=[IO.Compression.GZipStream]::new([Console]::OpenStandardOutput(),[IO.Compression.CompressionMode]::Compress); ",
            "try {$inputStream.CopyTo($gzip)} finally {$gzip.Dispose()}"
        )]);
        command
    } else {
        let mut command = Command::new("gzip");
        command.arg("-c");
        command
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let status = command.stdin(input).stdout(file).status();
    drop(command);
    let result = status.and_then(|status| {
        if status.success() {
            fs::rename(&temporary, &output)?;
            fs::remove_file(path)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Other,
                format!("gzip exited with {status}"),
            ))
        }
    });
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logfile_rolls_on_time_boundary_and_preserves_active_log() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "zlinker-log-test-{}-{}",
            std::process::id(),
            timestamp().as_nanos()
        ));
        fs::create_dir(&dir)?;
        let active = dir.join("server.log");
        let mut settings = Settings::new(false);
        settings.rotate_bytes = 0;
        settings.rotate_seconds = 60;
        settings.compress = false;
        let mut log = Archive::open(&active)?;
        log.write(&settings, 90, "first")?;
        log.write(&settings, 119, "same interval")?;
        log.write(&settings, 120, "next interval")?;
        assert_eq!(
            fs::read_to_string(dir.join("server.log.120.0"))?,
            "first\nsame interval\n"
        );
        assert_eq!(fs::read_to_string(active)?, "next interval\n");
        drop(log);
        fs::remove_file(dir.join("server.log"))?;
        fs::remove_file(dir.join("server.log.120.0"))?;
        fs::remove_dir(dir)
    }
}
