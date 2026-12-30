//! Local speech recognition in `desktop/speech.py`, one base64 clip per line.
use crate::process;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

pub struct Speech {
    child: Mutex<Child>,
    clips: mpsc::Sender<String>,
    /// Locked while a clip is being recognized.
    replies: Mutex<mpsc::Receiver<Option<String>>>,
}

impl Speech {
    /// `None` when local speech is not installed.
    /// `words` is the user's word list, which may not exist.
    pub fn start(python: &Path, script: &Path, words: &Path) -> Option<Self> {
        if !python.exists() {
            return None;
        }
        let mut child = process::command(python)
            .arg("-I")
            .arg(script)
            .arg(words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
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
                if line == "ready" {
                    continue;
                }
                // speech.py prints null when it failed on the clip.
                let reply = match serde_json::from_str(&line) {
                    Ok(Value::Null) => None,
                    Ok(Value::String(text)) => Some(text),
                    _ => Some(String::new()),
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

    /// Waits for a clip already being recognized. `None` when the recognizer failed or took over
    /// 8 seconds. A timeout kills it, so every later call fails until it is started again.
    /// `names` are on the screen now, so they are more likely to be said.
    pub fn transcribe(&self, wav: &[u8], names: &[String]) -> Option<String> {
        let replies = self.replies.lock().unwrap();
        let clip = format!("{}\t{}\n", BASE64_STANDARD.encode(wav), json!(names));
        self.clips.send(clip).ok()?;
        replies
            .recv_timeout(Duration::from_secs(8))
            .unwrap_or_else(|_| {
                self.close();
                None
            })
    }

    pub fn close(&self) {
        process::kill(&self.child);
    }
}
