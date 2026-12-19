//! Push-to-talk: record from the default microphone while the talk key is held, then
//! transcribe locally with Whisper. Audio never leaves the PC; only the text goes to Claude.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};

#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    Listening,
    Transcribing,
    Transcript(String),
    ModelMissing(PathBuf),
    Download(u64, u64),
    Ready,
    Error(String),
}

pub enum VoiceCmd {
    Start,
    Stop,
    DownloadModel,
}

pub fn model_path(cfg: &crate::config::Config) -> PathBuf {
    crate::config::home_dir()
        .join("models")
        .join(&cfg.whisper_model)
}

pub fn model_url(file: &str) -> String {
    format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{file}")
}

/// Linear resampling to 16 kHz mono, which Whisper expects.
pub fn resample_to_16k(samples: &[f32], rate: u32) -> Vec<f32> {
    if rate == 16_000 || samples.is_empty() {
        return samples.to_vec();
    }
    let ratio = rate as f64 / 16_000.0;
    let n = (samples.len() as f64 / ratio).floor() as usize;
    (0..n)
        .map(|i| {
            let pos = i as f64 * ratio;
            let j = pos.floor() as usize;
            let t = (pos - j as f64) as f32;
            let a = samples[j];
            let b = *samples.get(j + 1).unwrap_or(&a);
            a + (b - a) * t
        })
        .collect()
}

/// Whisper invents text for silence; skip clips that are too short or too quiet.
pub fn worth_transcribing(samples_16k: &[f32]) -> bool {
    if samples_16k.len() < 16_000 / 3 {
        return false;
    }
    let rms = (samples_16k.iter().map(|s| s * s).sum::<f32>() / samples_16k.len() as f32).sqrt();
    rms > 0.004
}

/// Remove Whisper's non-speech markers like "[BLANK_AUDIO]" or "(music)".
pub fn clean_transcript(t: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in t.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(feature = "voice")]
mod imp {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::{Arc, Mutex};

    pub fn spawn(
        cfg: crate::config::Config,
        events: impl Fn(VoiceEvent) + Send + 'static,
    ) -> Sender<VoiceCmd> {
        let (tx, rx) = channel::<VoiceCmd>();
        std::thread::Builder::new()
            .name("skyclaude-voice".into())
            .spawn(move || {
                let path = model_path(&cfg);
                if !path.exists() {
                    events(VoiceEvent::ModelMissing(path.clone()));
                } else {
                    events(VoiceEvent::Ready);
                }
                let mut ctx: Option<whisper_rs::WhisperContext> = None;
                let mut stream: Option<cpal::Stream> = None;
                let buf = Arc::new(Mutex::new(Vec::<f32>::new()));
                let mut rate = 16_000u32;
                for cmd in rx {
                    match cmd {
                        VoiceCmd::DownloadModel => {
                            match download(&model_url(&cfg.whisper_model), &path, &events) {
                                Ok(()) => events(VoiceEvent::Ready),
                                Err(e) => {
                                    events(VoiceEvent::Error(format!("model download failed: {e}")))
                                }
                            }
                        }
                        VoiceCmd::Start => {
                            if stream.is_some() {
                                continue;
                            }
                            if !path.exists() {
                                events(VoiceEvent::ModelMissing(path.clone()));
                                continue;
                            }
                            buf.lock().unwrap().clear();
                            match open_mic(buf.clone()) {
                                Ok((s, r)) => {
                                    rate = r;
                                    stream = Some(s);
                                    events(VoiceEvent::Listening);
                                }
                                Err(e) => events(VoiceEvent::Error(format!("microphone: {e}"))),
                            }
                        }
                        VoiceCmd::Stop => {
                            let Some(s) = stream.take() else { continue };
                            // A short tail so the last word is not clipped.
                            std::thread::sleep(std::time::Duration::from_millis(150));
                            drop(s);
                            let audio =
                                resample_to_16k(&std::mem::take(&mut *buf.lock().unwrap()), rate);
                            if !worth_transcribing(&audio) {
                                events(VoiceEvent::Ready);
                                continue;
                            }
                            events(VoiceEvent::Transcribing);
                            if ctx.is_none() {
                                match whisper_rs::WhisperContext::new_with_params(
                                    &path.to_string_lossy(),
                                    whisper_rs::WhisperContextParameters::default(),
                                ) {
                                    Ok(c) => ctx = Some(c),
                                    Err(e) => {
                                        events(VoiceEvent::Error(format!(
                                            "could not load {}: {e}",
                                            path.display()
                                        )));
                                        continue;
                                    }
                                }
                            }
                            match transcribe(ctx.as_ref().unwrap(), &audio, &cfg.voice_language) {
                                Ok(t) if !t.is_empty() => events(VoiceEvent::Transcript(t)),
                                Ok(_) => events(VoiceEvent::Ready),
                                Err(e) => events(VoiceEvent::Error(format!("transcription: {e}"))),
                            }
                        }
                    }
                }
            })
            .expect("spawn voice thread");
        tx
    }

    fn open_mic(buf: Arc<Mutex<Vec<f32>>>) -> anyhow::Result<(cpal::Stream, u32)> {
        let host = cpal::default_host();
        let dev = host
            .default_input_device()
            .ok_or_else(|| anyhow::anyhow!("no microphone found"))?;
        let supported = dev.default_input_config()?;
        let channels = supported.channels() as usize;
        let rate = supported.sample_rate().0;
        let config: cpal::StreamConfig = supported.config();
        let err = |e| eprintln!("skyclaude: microphone error: {e}");
        let push = move |mono: &mut dyn Iterator<Item = f32>| {
            let mut b = buf.lock().unwrap();
            b.extend(mono);
            // Cap at two minutes.
            let cap = rate as usize * 120;
            if b.len() > cap {
                let extra = b.len() - cap;
                b.drain(..extra);
            }
        };
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => dev.build_input_stream(
                &config,
                move |data: &[f32], _: &_| {
                    push(
                        &mut data
                            .chunks(channels)
                            .map(|c| c.iter().sum::<f32>() / c.len() as f32),
                    )
                },
                err,
                None,
            )?,
            cpal::SampleFormat::I16 => dev.build_input_stream(
                &config,
                move |data: &[i16], _: &_| {
                    push(&mut data.chunks(channels).map(|c| {
                        c.iter().map(|s| *s as f32 / 32768.0).sum::<f32>() / c.len() as f32
                    }))
                },
                err,
                None,
            )?,
            cpal::SampleFormat::U16 => dev.build_input_stream(
                &config,
                move |data: &[u16], _: &_| {
                    push(&mut data.chunks(channels).map(|c| {
                        c.iter()
                            .map(|s| (*s as f32 - 32768.0) / 32768.0)
                            .sum::<f32>()
                            / c.len() as f32
                    }))
                },
                err,
                None,
            )?,
            other => anyhow::bail!("unsupported microphone sample format {other:?}"),
        };
        stream.play()?;
        Ok((stream, rate))
    }

    fn transcribe(
        ctx: &whisper_rs::WhisperContext,
        audio: &[f32],
        lang: &str,
    ) -> anyhow::Result<String> {
        let mut state = ctx.create_state()?;
        let mut p =
            whisper_rs::FullParams::new(whisper_rs::SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some(if lang.is_empty() { "auto" } else { lang }));
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8) as i32;
        p.set_n_threads(threads);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_no_context(true);
        p.set_suppress_blank(true);
        state.full(p, audio)?;
        let n = state.full_n_segments()?;
        let mut text = String::new();
        for i in 0..n {
            text.push_str(&state.full_get_segment_text(i)?);
        }
        Ok(clean_transcript(&text))
    }

    fn download(
        url: &str,
        path: &std::path::Path,
        events: &impl Fn(VoiceEvent),
    ) -> anyhow::Result<()> {
        use std::io::{Read, Write};
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let client = reqwest::blocking::Client::builder()
            .timeout(None::<std::time::Duration>)
            .build()?;
        let mut resp = client.get(url).send()?.error_for_status()?;
        let total = resp.content_length().unwrap_or(0);
        let part = path.with_extension("part");
        let mut file = std::fs::File::create(&part)?;
        let mut done = 0u64;
        let mut chunk = vec![0u8; 1 << 16];
        let mut last = std::time::Instant::now();
        loop {
            let n = resp.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            file.write_all(&chunk[..n])?;
            done += n as u64;
            if last.elapsed().as_millis() > 200 {
                events(VoiceEvent::Download(done, total));
                last = std::time::Instant::now();
            }
        }
        file.flush()?;
        drop(file);
        if total > 0 && done != total {
            anyhow::bail!("download incomplete ({done} of {total} bytes)");
        }
        std::fs::rename(part, path)?;
        Ok(())
    }
}

#[cfg(feature = "voice")]
pub use imp::spawn;

/// Builds without the `voice` feature: report that voice is off.
#[cfg(not(feature = "voice"))]
pub fn spawn(
    _cfg: crate::config::Config,
    events: impl Fn(VoiceEvent) + Send + 'static,
) -> Sender<VoiceCmd> {
    let (tx, rx) = channel::<VoiceCmd>();
    std::thread::spawn(move || {
        for _ in rx {
            events(VoiceEvent::Error(
                "this build has no voice support (built without the `voice` feature)".into(),
            ));
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_to_16k() {
        let src: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        let out = resample_to_16k(&src, 48_000);
        assert_eq!(out.len(), 16_000);
        assert!((out[8000] - 0.5).abs() < 0.001);
        assert_eq!(resample_to_16k(&src[..10], 16_000).len(), 10);
    }

    #[test]
    fn silence_is_skipped() {
        assert!(!worth_transcribing(&vec![0.0; 16_000]));
        assert!(!worth_transcribing(&vec![0.5; 1000]));
        let tone: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        assert!(worth_transcribing(&tone));
    }

    #[test]
    fn cleans_markers() {
        assert_eq!(
            clean_transcript(" [BLANK_AUDIO] open notepad (music) "),
            "open notepad"
        );
        assert_eq!(clean_transcript("เปิด notepad"), "เปิด notepad");
    }
}
