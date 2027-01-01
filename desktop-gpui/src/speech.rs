//! Local speech recognition in `desktop/speech.py`, one base64 clip per line.
use crate::process;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

/// How many stderr lines of the recognizer are kept, and how long each may be.
const LINES: usize = 40;
const LINE: usize = 300;

pub struct Speech {
    child: Mutex<Child>,
    clips: mpsc::Sender<String>,
    /// Locked while a clip is being recognized.
    replies: Mutex<mpsc::Receiver<String>>,
}

impl Speech {
    /// `None` when local speech is not installed.
    /// `words` is the user's word list, which may not exist. The last lines of its errors go to
    /// `log`.
    pub fn start(python: &Path, script: &Path, words: &Path, log: &Path) -> Option<Self> {
        if !python.exists() {
            return None;
        }
        let mut child = process::command(python)
            .arg("-I")
            .arg(script)
            .arg(words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
        let (stderr, log) = (child.stderr.take()?, log.to_owned());
        thread::spawn(move || keep_last(stderr, &log));
        // The model may still be loading, so a thread writes the pipe and the timeout below holds.
        let (clips, queue) = mpsc::channel::<String>();
        thread::spawn(move || {
            for clip in queue {
                if stdin.write_all(clip.as_bytes()).is_err() {
                    return;
                }
            }
        });
        let (done, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                // speech.py prints null when it failed on the clip, which is no reason to restart.
                // "ready" and whatever a library prints are no replies.
                let reply = match serde_json::from_str(&line) {
                    Ok(Value::Null) => String::new(),
                    Ok(Value::String(text)) => text,
                    _ => continue,
                };
                if done.send(reply).is_err() {
                    return;
                }
            }
        });
        Some(Self {
            child: Mutex::new(child),
            clips,
            replies: Mutex::new(replies),
        })
    }

    /// Waits for a clip already being recognized. `None` when the recognizer ended or took over
    /// 8 seconds. A timeout kills it, so every later call fails until it is started again.
    /// `names` are on the screen now, so they are more likely to be said.
    pub fn transcribe(&self, wav: &[u8], names: &[String]) -> Option<String> {
        let replies = self.replies.lock().unwrap();
        let clip = format!("{}\t{}\n", BASE64_STANDARD.encode(wav), json!(names));
        self.clips.send(clip).ok()?;
        replies
            .recv_timeout(Duration::from_secs(8))
            .inspect_err(|_| self.close())
            .ok()
    }

    pub fn close(&self) {
        process::kill(&self.child);
    }
}

/// Appends the lines of `errors` to `log`, which never holds more than the last few.
fn keep_last(errors: impl Read, log: &Path) {
    let mut last: VecDeque<String> = fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    for line in BufReader::new(errors).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        last.push_back(line.trim_end().chars().take(LINE).collect());
        while last.len() > LINES {
            last.pop_front();
        }
        let text: String = last.iter().map(|line| format!("{line}\n")).collect();
        // A log that cannot be written must not stop anything.
        let _ = fs::write(log, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_log_keeps_only_the_last_lines() {
        let log = std::env::temp_dir().join(format!("lucius-speech-{}.log", std::process::id()));
        fs::write(&log, "old\n").unwrap();
        keep_last(&b"first\r\n"[..], &log);
        assert_eq!(fs::read_to_string(&log).unwrap(), "old\nfirst\n");
        let many: String = (0..100).map(|n| format!("{n}\n")).collect();
        keep_last(many.as_bytes(), &log);
        let text = fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().count(), LINES);
        assert!(text.ends_with("99\n"));
        fs::remove_file(log).unwrap();
    }
}
