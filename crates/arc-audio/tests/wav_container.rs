//! The streaming WAV header must be readable by a real demuxer, and an `RF64` file above the 32-bit
//! RIFF limit must still describe its full length (audit F-17).
//!
//! `ffprobe` comes from the pinned FFmpeg package (`scripts/dev-env.sh` puts it on `PATH`). Without
//! it the container checks are skipped so the suite still runs on a machine with no media tools.

use arc_audio::{MAX_WAV_FRAMES, WavWriter};
use std::path::{Path, PathBuf};
use std::process::Command;

fn ffprobe() -> Option<PathBuf> {
    let dir = std::env::var_os("ARCLINE_FFMPEG_DIR")?;
    let exe = Path::new(&dir).join("bin").join(if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    });
    exe.is_file().then_some(exe)
}

/// `stream=...` fields of the single audio stream, via `-of default=nw=1`.
fn probe(exe: &Path, file: &Path) -> Vec<String> {
    let out = Command::new(exe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,sample_rate,channels,channels,duration",
            "-of",
            "default=nw=1",
        ])
        .arg(file)
        .output()
        .expect("ffprobe runs");
    assert!(
        out.status.success(),
        "ffprobe failed on {}: {}",
        file.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "ffprobe reported problems: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

fn relative_samples(rate: u32) -> Vec<f32> {
    (0..rate * 2)
        .map(|i| ((i / 2) as f32 / rate as f32 * std::f32::consts::TAU).sin())
        .collect()
}

/// A plain WAV written by the streaming writer is a WAVE_FORMAT_EXTENSIBLE float stream that a real
/// demuxer reads at the declared rate, channel count and duration.
#[test]
fn ffprobe_reads_the_streaming_header() {
    let Some(exe) = ffprobe() else {
        eprintln!("skipped: ARCLINE_FFMPEG_DIR/ffprobe not available");
        return;
    };
    let dir = tempfile::tempdir().expect("tmp");
    let file = dir.path().join("one-second.wav");
    let rate = 48_000;
    let mut w = WavWriter::begin(&file, rate, rate as u64).expect("begin");
    w.write_block(&relative_samples(rate)).expect("block");
    w.finish().expect("finish");

    let fields = probe(&exe, &file);
    assert!(
        fields.contains(&"codec_name=pcm_f32le".to_string()),
        "{fields:?}"
    );
    assert!(
        fields.contains(&"sample_rate=48000".to_string()),
        "{fields:?}"
    );
    assert!(fields.contains(&"channels=2".to_string()), "{fields:?}");
    let duration: f64 = fields
        .iter()
        .find_map(|f| f.strip_prefix("duration="))
        .expect("duration")
        .parse()
        .expect("seconds");
    assert!(
        (duration - 1.0).abs() < 0.001,
        "declared duration {duration} must be the samples written"
    );
}

/// One second of audio appended after a 4 GiB+ expectation: `ffprobe` must still see the whole
/// stream, which it cannot do from a truncated 32-bit size (audit F-17).
#[test]
#[ignore = "writes a 4 GiB+ file (~50 s); run with --ignored"]
fn ffprobe_reads_an_rf64_file_above_four_gigabytes() {
    let Some(exe) = ffprobe() else {
        eprintln!("skipped: ARCLINE_FFMPEG_DIR/ffprobe not available");
        return;
    };
    let dir = tempfile::tempdir().expect("tmp");
    let file = dir.path().join("long.wav");
    // Just over the 32-bit limit, then one more second of real samples at the end.
    let frames = MAX_WAV_FRAMES + 48_000;
    let mut w = WavWriter::begin(&file, 48_000, frames).expect("begin");
    let per_block = (1 << 20) / 8;
    let zeros = vec![0.0f32; per_block * 2];
    let mut written = 0u64;
    while written + 48_000 < frames {
        let n = ((frames - 48_000 - written) as usize).min(per_block);
        w.write_block(&zeros[..n * 2]).expect("block");
        written += n as u64;
    }
    w.write_block(&relative_samples(48_000)).expect("tail");
    w.finish().expect("finish");

    let fields = probe(&exe, &file);
    assert!(
        fields.contains(&"codec_name=pcm_f32le".to_string()),
        "{fields:?}"
    );
    let duration: f64 = fields
        .iter()
        .find_map(|f| f.strip_prefix("duration="))
        .expect("duration")
        .parse()
        .expect("seconds");
    let expected = frames as f64 / 48_000.0;
    assert!(
        (duration - expected).abs() < 1.0,
        "declared {duration}s, expected {expected}s: the RF64 sizes must cover the whole stream"
    );
}
