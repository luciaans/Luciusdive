//! Microphone capture and the silence rules that end a recording.
use cpal::{
    FromSample, SizedSample, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const WINDOW: usize = 2048;
const TICK: Duration = Duration::from_millis(40);
/// A pause this long is transcribed while the recording goes on. Its words then decide how long the
/// silence must last.
const DRAFT: u64 = 320;
/// Longer recordings are mostly talk in the room. Transcribing each of their pauses anew would keep
/// the GPU busy.
const DRAFT_MAX: u64 = 10_000;
/// The silence that ends a command until its words are known.
pub const SILENCE: u64 = 1200;
/// The noise floor never falls below this, because a floor of 0 can never rise again.
const FLOOR_MIN: f32 = 0.001;
/// A signal this loud counts as a voice before it has shown any contrast.
const LOUD: f32 = 0.04;

/// Turns a clip into what was heard and the silence in milliseconds that should end the recording.
pub type Listener<T> = Arc<dyn Fn(&[u8]) -> (T, u64) + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Hands-free listening is on and waits for a command, however long that takes.
    Command,
    /// A task runs and the widget listens for "stop" or "Lucius, ...".
    BargeIn,
}

/// Decides when a recording ends from one loudness value per tick.
pub struct Endpoint {
    purpose: Purpose,
    peak: f32,
    /// The room's own noise: it drops with the loudness at once and rises slowly.
    floor: f32,
    voiced: u32,
    /// Ticks, and how many of them were far below the peak.
    ticks: u32,
    quiet: u32,
    /// Quiet sound that counts as speech once the level drops far below it: how many ticks, the
    /// loudest and the last one.
    pending: (u32, f32, u64),
    start: u64,
    last_voice: u64,
    /// The silence that ends a command.
    limit: u64,
}

impl Endpoint {
    pub fn new(purpose: Purpose) -> Self {
        Self {
            purpose,
            peak: 0.,
            floor: f32::INFINITY,
            voiced: 0,
            ticks: 0,
            quiet: 0,
            pending: (0, 0., 0),
            start: 0,
            last_voice: 0,
            limit: SILENCE,
        }
    }

    pub fn spoke(&self) -> bool {
        self.voiced >= 5
    }

    /// Speech has pauses. Sound that stays near its peak is a fan or an engine.
    pub fn steady(&self) -> bool {
        self.quiet * 10 < self.ticks
    }

    /// Nothing worth keeping was heard yet.
    fn waiting(&self) -> bool {
        self.purpose == Purpose::Command && self.voiced == 0
    }

    /// `now` is milliseconds since the recording started. Returns true when it should end.
    pub fn push(&mut self, rms: f32, now: u64) -> bool {
        self.floor = rms.min(self.floor * 1.01).max(FLOOR_MIN);
        // While waiting, old clicks must not add up to speech or raise the threshold.
        if self.purpose == Purpose::Command && !self.spoke() && now - self.last_voice > 1200 {
            *self = Self {
                start: now,
                last_voice: self.last_voice,
                floor: self.floor,
                ..Self::new(self.purpose)
            };
        }
        self.peak = self.peak.max(rms);
        self.ticks += 1;
        self.quiet += u32::from(rms < self.peak * 0.3);
        let quiet_room = match self.purpose {
            Purpose::Command => (self.peak * 0.1).clamp(0.004, 0.02),
            Purpose::BargeIn => 0.02,
        };
        // A fan louder than that must not read as speech. Half the peak is the ceiling, but only
        // once the signal is loud or has shown contrast, or a steady fan would pass under it. A
        // recording that starts in the middle of a quiet word is counted when the word ends.
        let capped = quiet_room.max((self.floor * 2.35).min(self.peak * 0.5));
        let threshold = if self.quiet > 0 || self.peak >= LOUD {
            capped
        } else {
            quiet_room.max(self.floor * 2.35)
        };
        let (count, loudest, at) = self.pending;
        if rms < loudest * 0.3 {
            self.voiced += count;
            self.last_voice = self.last_voice.max(at);
            self.pending = (0, 0., 0);
        } else if rms > capped && rms <= threshold {
            self.pending = (count + 1, loudest.max(rms), now);
        }
        if rms > threshold {
            self.voiced += 1;
            self.last_voice = now;
            self.limit = SILENCE;
        }
        let silence = now - self.last_voice;
        match (self.purpose, self.spoke()) {
            (Purpose::Command, spoke) => {
                spoke && (silence > self.limit || now - self.start >= 40_000)
            }
            (Purpose::BargeIn, true) => silence > 600 || now > 15_000,
            (Purpose::BargeIn, false) => now > 6000,
        }
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// Loudness without the rumble below a voice, such as fans and desk thumps (80 Hz high-pass).
fn voice_rms(samples: &[f32], rate: u32) -> f32 {
    let keep = 1. / (1. + std::f32::consts::TAU * 80. / rate as f32);
    let (mut last, mut out) = (samples.first().copied().unwrap_or(0.), 0.);
    let filtered: Vec<f32> = samples
        .iter()
        .map(|&x| {
            out = keep * (out + x - last);
            last = x;
            out
        })
        .collect();
    rms(&filtered)
}

/// 0 for silence, 1 for full scale.
pub fn level(rms: f32) -> f32 {
    (1. + rms.log10() / 3.).clamp(0., 1.)
}

/// Mono 16-bit WAV. Quiet mics are raised because there is no browser gain control here, by at
/// most 8 times, so speech.py still drops clips that hold only noise.
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let loudest = samples.iter().fold(0f32, |loudest, x| loudest.max(x.abs()));
    let gain = (0.3 / loudest.max(f32::EPSILON)).clamp(1., 8.);
    let size = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // mono
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for x in samples {
        let sample = (x * gain).clamp(-1., 1.) * f32::from(i16::MAX);
        out.extend((sample as i16).to_le_bytes());
    }
    out
}

pub struct Clip<T> {
    pub wav: Vec<u8>,
    /// Someone spoke, as far as loudness tells.
    pub spoke: bool,
    /// What the listener made of it, when it heard all of it already.
    pub heard: Option<T>,
    /// From the last sound of the voice to the end of the recording.
    pub silence: Duration,
}

pub struct Mic {
    _stream: Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    lost: Arc<AtomicBool>,
    rate: u32,
}

impl Mic {
    pub fn open() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("No microphone.")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let samples = Arc::new(Mutex::new(Vec::new()));
        let lost = Arc::new(AtomicBool::new(false));
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => stream::<f32>(&device, &supported, &samples, &lost),
            cpal::SampleFormat::I16 => stream::<i16>(&device, &supported, &samples, &lost),
            cpal::SampleFormat::I32 => stream::<i32>(&device, &supported, &samples, &lost),
            other => return Err(format!("Unsupported microphone format {other}.")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self {
            _stream: stream,
            samples,
            lost,
            rate: supported.sample_rate(),
        })
    }

    /// Records until the speaker stops or the device goes away.
    /// Returns `None` when `stop` was set.
    pub fn capture<T: Send + 'static>(
        &self,
        purpose: Purpose,
        stop: &AtomicBool,
        mut on_level: impl FnMut(f32),
        listener: Option<Listener<T>>,
    ) -> Option<Clip<T>> {
        self.samples.lock().unwrap().clear();
        let start = Instant::now();
        let mut endpoint = Endpoint::new(purpose);
        // The transcript of the current pause, and when that pause began.
        let mut draft: Option<(u64, mpsc::Receiver<(T, u64)>)> = None;
        let mut heard = None;
        loop {
            thread::sleep(TICK);
            let loudness = {
                let mut samples = self.samples.lock().unwrap();
                if endpoint.waiting() {
                    // Keep half a second, because words start quietly.
                    let old = samples.len().saturating_sub(self.rate as usize / 2);
                    samples.drain(..old);
                }
                voice_rms(&samples[samples.len().saturating_sub(WINDOW)..], self.rate)
            };
            on_level(level(loudness));
            let now = start.elapsed().as_millis() as u64;
            let mut ended = endpoint.push(loudness, now);
            if let Some(listener) = &listener {
                if draft
                    .as_ref()
                    .is_some_and(|(pause, _)| *pause != endpoint.last_voice)
                {
                    // The voice went on.
                    (draft, heard) = (None, None);
                }
                let paused =
                    endpoint.spoke() && !endpoint.steady() && now - endpoint.start < DRAFT_MAX;
                if draft.is_none() && paused && now - endpoint.last_voice > DRAFT {
                    let clip = wav(&self.samples.lock().unwrap(), self.rate);
                    let (listener, (done, words)) = (listener.clone(), mpsc::channel());
                    thread::spawn(move || {
                        let _ = done.send(listener(&clip));
                    });
                    draft = Some((endpoint.last_voice, words));
                }
                if heard.is_none()
                    && let Some((_, words)) = &draft
                {
                    match words.try_recv() {
                        Ok((words, silence)) => {
                            heard = Some(words);
                            endpoint.limit = silence;
                        }
                        // Transcribing again would only take longer.
                        Err(mpsc::TryRecvError::Empty) => ended = false,
                        Err(mpsc::TryRecvError::Disconnected) => {}
                    }
                }
            }
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if ended || self.lost() {
                break;
            }
        }
        let samples = std::mem::take(&mut *self.samples.lock().unwrap());
        Some(Clip {
            wav: wav(&samples, self.rate),
            spoke: endpoint.spoke() && !endpoint.steady(),
            heard,
            silence: start
                .elapsed()
                .saturating_sub(Duration::from_millis(endpoint.last_voice)),
        })
    }

    /// The device was unplugged or taken away.
    pub fn lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

fn stream<T: SizedSample>(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    samples: &Arc<Mutex<Vec<f32>>>,
    lost: &Arc<AtomicBool>,
) -> Result<Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let channels = usize::from(supported.channels());
    let (samples, lost) = (samples.clone(), lost.clone());
    device.build_input_stream(
        supported.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mono = data.chunks_exact(channels).map(|frame| {
                let sum: f32 = frame
                    .iter()
                    .map(|&s| <f32 as FromSample<T>>::from_sample_(s))
                    .sum();
                sum / channels as f32
            });
            samples.lock().unwrap().extend(mono);
        },
        move |error| {
            if !matches!(
                error.kind(),
                cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
            ) {
                lost.store(true, Ordering::Relaxed);
            }
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds (loudness, milliseconds) segments and returns when the recording ended.
    fn ends(purpose: Purpose, segments: &[(f32, u64)]) -> Option<u64> {
        let mut endpoint = Endpoint::new(purpose);
        let mut now = 0;
        for &(loudness, length) in segments {
            let until = now + length;
            while now < until {
                now += 40;
                if endpoint.push(loudness, now) {
                    return Some(now);
                }
            }
        }
        None
    }

    #[test]
    fn a_command_ends_after_1200_ms_of_silence_that_follows_speech() {
        let command = |segments: &[_]| ends(Purpose::Command, segments);
        assert_eq!(command(&[(0.1, 400), (0., 5000)]), Some(1640));
        // Quiet mics count too.
        assert_eq!(command(&[(0.005, 400), (0., 5000)]), Some(1640));
        // A pause inside the sentence does not send it.
        assert_eq!(command(&[(0.1, 400), (0., 1000), (0.1, 400)]), None);
        // A click is not speech, and silence alone never sends.
        assert_eq!(command(&[(0.1, 80), (0., 10_000)]), None);
        assert_eq!(command(&[(0.1, 60_000)]), Some(40_000));
    }

    #[test]
    fn known_words_change_the_silence_only_until_the_voice_goes_on() {
        let mut endpoint = Endpoint::new(Purpose::Command);
        let mut now = 0;
        let mut feed = |endpoint: &mut Endpoint, loudness: f32, ms: u64| {
            let until = now + ms;
            while now < until {
                now += 40;
                if endpoint.push(loudness, now) {
                    return Some(now);
                }
            }
            None
        };
        assert_eq!(feed(&mut endpoint, 0.1, 400), None);
        assert_eq!(feed(&mut endpoint, 0., 400), None);
        endpoint.limit = 600;
        // "buka discord" ... "terus kirim halo"
        assert_eq!(feed(&mut endpoint, 0.1, 400), None);
        assert_eq!(feed(&mut endpoint, 0., 1000), None);
        endpoint.limit = 600;
        assert_eq!(feed(&mut endpoint, 0., 400), Some(2240));
    }

    #[test]
    fn waiting_for_a_command_has_no_limit() {
        let command = |segments: &[_]| ends(Purpose::Command, segments);
        assert_eq!(command(&[(0., 600_000)]), None);
        // Clicks far apart never add up to speech.
        assert_eq!(command(&[[(0.1, 80), (0., 2000)]; 20].concat()), None);
        // The limit counts from the speech, not from the start of the wait.
        assert_eq!(command(&[(0., 60_000), (0.1, 30_000)]), None);
        assert_eq!(
            command(&[(0., 60_000), (0.1, 400), (0., 5000)]),
            Some(61_640)
        );
    }

    #[test]
    fn steady_noise_is_not_speech() {
        let steady = |pattern: &[f32]| {
            let mut endpoint = Endpoint::new(Purpose::Command);
            for (tick, &loudness) in (1..).zip(pattern) {
                endpoint.push(loudness, tick * 40);
            }
            assert!(endpoint.spoke());
            endpoint.steady()
        };
        assert!(steady(&[0.05, 0.04, 0.06].repeat(300)));
        assert!(!steady(&[0.05, 0.08, 0.06, 0.01].repeat(200)));
        assert!(!steady(&[vec![0.1; 10], vec![0.; 31]].concat()));
    }

    #[test]
    fn a_command_ends_in_a_noisy_room() {
        let command = |segments: &[_]| ends(Purpose::Command, segments);
        assert_eq!(
            command(&[(0.03, 5000), (0.2, 1000), (0.03, 5000)]),
            Some(7240)
        );
    }

    #[test]
    fn a_silent_first_tick_does_not_pin_the_noise_floor() {
        // A floor stuck at 0 would keep the fan "speaking" until the 40 s limit.
        let end = ends(Purpose::Command, &[(0., 40), (0.03, 60_000)]);
        assert!(end.is_some_and(|end| end < 15_000), "{end:?}");
    }

    #[test]
    fn a_fan_before_the_first_word_is_not_speech() {
        assert_eq!(ends(Purpose::Command, &[(0.03, 60_000)]), None);
        assert_eq!(
            ends(
                Purpose::Command,
                &[(0.03, 60_000), (0.2, 400), (0.03, 5000)]
            ),
            Some(61_640)
        );
        assert_eq!(ends(Purpose::BargeIn, &[(0.03, 10_000)]), Some(6040));
    }

    #[test]
    fn rumble_is_quieter_than_a_voice() {
        let tone = |hz: f32| {
            let wave = (0..4800).map(|i| (std::f32::consts::TAU * hz * i as f32 / 48_000.).sin());
            voice_rms(&wave.collect::<Vec<_>>(), 48_000)
        };
        assert!(tone(20.) < 0.25 * tone(1000.));
        assert!(tone(1000.) > 0.6);
    }

    #[test]
    fn barge_in_uses_shorter_limits() {
        let barge_in = |segments: &[_]| ends(Purpose::BargeIn, segments);
        assert_eq!(barge_in(&[(0.1, 400), (0., 5000)]), Some(1040));
        assert_eq!(barge_in(&[(0.01, 10_000)]), Some(6040));
        assert_eq!(barge_in(&[(0.1, 60_000)]), Some(15_040));
    }

    #[test]
    fn wav_has_a_valid_header_and_bounded_gain() {
        let quiet = wav(&[0.01, -0.01], 48_000);
        assert_eq!(quiet.len(), 48);
        assert_eq!(
            (&quiet[..4], &quiet[8..16]),
            (&b"RIFF"[..], &b"WAVEfmt "[..])
        );
        assert_eq!(quiet[24..28], 48_000u32.to_le_bytes());
        let first = |wav: &[u8]| i16::from_le_bytes([wav[44], wav[45]]);
        assert!((2620..=2622).contains(&first(&quiet))); // 0.01 * 8
        assert_eq!(first(&wav(&[1.], 48_000)), i16::MAX);
        assert_eq!(wav(&[], 48_000).len(), 44);
        assert_eq!((level(rms(&[])), level(1.)), (0., 1.));
    }
}
