//! A small local record of how long each command took, and microphone clips when the user asks for
//! them. Both stay in the Lucius data folder.
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

/// The log is cut to its newer half beyond this many bytes, which is about 1000 commands.
const LIMIT: usize = 256 * 1024;
const CLIPS: usize = 30;

/// How a spoken command was heard.
#[derive(Clone, Debug)]
pub struct Voice {
    pub text: String,
    /// From the last sound of the voice to the end of the recording.
    pub endpoint: Duration,
    pub stt: Duration,
}

/// "Wednesday 2026-12-30 09:15:02"
pub fn clock() -> String {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    // SAFETY: it only fills the struct it gets.
    let now = unsafe {
        let mut now = std::mem::zeroed();
        GetLocalTime(&mut now);
        now
    };
    format!(
        "{} {}-{:02}-{:02} {:02}:{:02}:{:02}",
        DAYS[usize::from(now.wDayOfWeek) % 7],
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond
    )
}

/// Adds one line to `file` and keeps the file small.
pub fn append(file: &Path, entry: &Value) -> io::Result<()> {
    if fs::metadata(file).is_ok_and(|info| info.len() > LIMIT as u64) {
        let text = fs::read_to_string(file)?;
        let half = text.len() / 2;
        let line = text.as_bytes()[half..].iter().position(|&b| b == b'\n');
        let newer = line.map_or("", |at| &text[half + at + 1..]);
        fs::write(file, newer)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(file, "{entry}")
}

/// Saves a clip next to its transcript and drops the oldest ones.
pub fn save_clip(dir: &Path, wav: &[u8], said: &str) -> io::Result<()> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    fs::create_dir_all(dir)?;
    fs::write(dir.join(format!("{at}.wav")), wav)?;
    fs::write(dir.join(format!("{at}.txt")), said)?;
    let mut clips: Vec<_> = fs::read_dir(dir)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|kind| kind == "wav"))
        .collect();
    // The names are milliseconds of equal length, so they sort by age.
    clips.sort();
    let old = clips.len().saturating_sub(CLIPS);
    for clip in &clips[..old] {
        fs::remove_file(clip)?;
        let _ = fs::remove_file(clip.with_extension("txt"));
    }
    Ok(())
}

pub fn millis(time: Option<Duration>) -> Value {
    json!(time.map(|time| time.as_millis() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_and_the_clips_stay_small() {
        let dir = std::env::temp_dir().join(format!("lucius-log-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("timing.jsonl");
        fs::write(&file, "{\"é\":1}\n".repeat(LIMIT / 8)).unwrap();
        append(&file, &json!({ "last": true })).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.len() < LIMIT);
        assert!(text.lines().all(|line| line.starts_with('{')));
        assert!(text.ends_with("{\"last\":true}\n"));

        let clips = dir.join("clips");
        for at in 0..CLIPS {
            fs::create_dir_all(&clips).unwrap();
            fs::write(clips.join(format!("{}.wav", 1_000_000_000_000 + at)), "").unwrap();
        }
        save_clip(&clips, b"RIFF", "buka discord").unwrap();
        let names = |kind: &str| {
            let files = fs::read_dir(&clips).unwrap();
            files
                .filter(|f| f.as_ref().unwrap().path().extension().unwrap() == kind)
                .count()
        };
        assert_eq!((names("wav"), names("txt")), (CLIPS, 1));
        assert!(!clips.join("1000000000000.wav").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
