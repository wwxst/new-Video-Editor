//! Arcline audio (docs/05): the sample-accurate mix graph shared by playback and export.
//!
//! Parity contract (docs/05 §7): [`Mixer::process`] computes every output sample from the sample
//! index alone, so rendering a range in blocks of any size yields identical samples. Real-time
//! playback and offline export call the same function; transport-speed WSOLA and scrub live in
//! the monitoring stage after the master bus and are not part of this crate's output.
//!
//! Sources are supplied through [`SampleSource`] so this crate never depends on FFmpeg.

use arc_core::ids::{AssetId, ClipId};
use arc_core::model::{Project, TrackKind};
use arc_core::time::{Ratio, Round, sample_index};
use std::io::Write;

/// Provides decoded audio at the sequence sample rate (interleaved stereo f32).
pub trait SampleSource {
    /// Fill `dst` (2 × frames) with the asset's samples starting at `start` (source sample index
    /// relative to the media start). Out-of-range samples must be zero.
    fn read(&mut self, asset: &AssetId, start: i64, dst: &mut [f32]) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq)]
struct ClipMix {
    clip: ClipId,
    asset: AssetId,
    /// Timeline sample range [start, end).
    start: i64,
    end: i64,
    /// Source sample at `start`.
    source_in: i64,
    speed: Ratio,
    gain: f32,
    pan_l: f32,
    pan_r: f32,
    fade_in: i64,
    fade_out: i64,
}

fn db_to_lin(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// Constant-power pan normalized to unity at center: pan ∈ [-1, 1].
fn pan_gains(pan: f64) -> (f32, f32) {
    let theta = (pan.clamp(-1.0, 1.0) + 1.0) * std::f64::consts::FRAC_PI_4;
    let k = std::f64::consts::SQRT_2;
    ((k * theta.cos()) as f32, (k * theta.sin()) as f32)
}

/// The mix of one sequence at one sample rate.
#[derive(Debug, Clone)]
pub struct Mixer {
    rate: u32,
    clips: Vec<ClipMix>,
    master_gain: f32,
    scratch: Vec<f32>,
}

impl Mixer {
    /// Build the mix from a snapshot: enabled, unmuted audio tracks; enabled media clips.
    /// Timeline positions map to samples with `Round::Nearest` (29.97 frame boundaries are not
    /// sample-aligned: one frame = 1601.6 samples at 48 kHz).
    pub fn new(project: &Project) -> Mixer {
        let rate = project.sequence().map(|s| s.sample_rate).unwrap_or(48_000);
        let mut clips = Vec::new();
        if let Some(seq) = project.sequence() {
            for t in seq.tracks.iter().filter(|t| {
                matches!(t.kind, TrackKind::Audio | TrackKind::Video) && t.enabled && !t.muted
            }) {
                for c in t.clips.iter().filter(|c| c.enabled) {
                    let Some(asset) = &c.asset else { continue };
                    let s = |x| sample_index(x, rate, Round::Nearest).unwrap_or(0);
                    let start = s(c.start);
                    let end = c.end().map(s).unwrap_or(start);
                    let (pan_l, pan_r) = pan_gains(c.audio.pan);
                    clips.push(ClipMix {
                        clip: c.id.clone(),
                        asset: asset.clone(),
                        start,
                        end,
                        source_in: s(c.source_in),
                        speed: c.speed,
                        gain: db_to_lin(c.audio.gain_db + t.gain_db),
                        pan_l,
                        pan_r,
                        fade_in: s(c.audio.fade_in),
                        fade_out: s(c.audio.fade_out),
                    });
                }
            }
        }
        Mixer {
            rate,
            clips,
            master_gain: 1.0,
            scratch: Vec::new(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Total length in samples (end of the last audio clip).
    pub fn len_samples(&self) -> i64 {
        self.clips.iter().map(|c| c.end).max().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// Mix timeline samples `[start, start + out.len()/2)` into `out` (interleaved stereo).
    pub fn process(
        &mut self,
        source: &mut dyn SampleSource,
        start: i64,
        out: &mut [f32],
    ) -> Result<(), String> {
        out.fill(0.0);
        let frames = (out.len() / 2) as i64;
        let end = start + frames;
        for c in &self.clips {
            let (a, b) = (start.max(c.start), end.min(c.end));
            if a >= b {
                continue;
            }
            // source position of output sample n: source_in + (n - start_c) × speed (exact)
            let (num, den) = (c.speed.num(), c.speed.den() as i64);
            let pos = |n: i64| -> (i64, i64) {
                let p = (n - c.start) * num;
                (c.source_in + p.div_euclid(den), p.rem_euclid(den))
            };
            let (first, _) = pos(a);
            let (last, _) = pos(b - 1);
            let need = (last - first + 2) as usize; // +1 for interpolation
            self.scratch.resize(need * 2, 0.0);
            source.read(&c.asset, first, &mut self.scratch)?;
            for n in a..b {
                let (i, rem) = pos(n);
                let j = (i - first) as usize;
                let f = rem as f32 / den as f32;
                let (l0, r0) = (self.scratch[j * 2], self.scratch[j * 2 + 1]);
                let (l, r) = if rem == 0 {
                    (l0, r0)
                } else {
                    let (l1, r1) = (self.scratch[j * 2 + 2], self.scratch[j * 2 + 3]);
                    (l0 + (l1 - l0) * f, r0 + (r1 - r0) * f)
                };
                let mut g = c.gain;
                if c.fade_in > 0 && n - c.start < c.fade_in {
                    g *= (n - c.start) as f32 / c.fade_in as f32;
                }
                if c.fade_out > 0 && c.end - n <= c.fade_out {
                    g *= (c.end - n - 1).max(0) as f32 / c.fade_out as f32;
                }
                let o = ((n - start) * 2) as usize;
                out[o] += l * g * c.pan_l;
                out[o + 1] += r * g * c.pan_r;
            }
        }
        if self.master_gain != 1.0 {
            for s in out.iter_mut() {
                *s *= self.master_gain;
            }
        }
        Ok(())
    }

    /// Offline render of `[start, end)` in fixed blocks.
    pub fn render(
        &mut self,
        source: &mut dyn SampleSource,
        start: i64,
        end: i64,
        block: usize,
    ) -> Result<Vec<f32>, String> {
        let mut out = vec![0f32; ((end - start).max(0) as usize) * 2];
        let mut pos = start;
        for chunk in out.chunks_mut(block * 2) {
            self.process(source, pos, chunk)?;
            pos += (chunk.len() / 2) as i64;
        }
        Ok(out)
    }
}

/// Write interleaved stereo f32 samples as a 32-bit float WAV.
///
/// A plain WAV carries 32-bit RIFF size fields, so the file cannot exceed 4 GiB and the header must
/// be written before the samples are known. The exporter therefore streams: [`WavWriter::begin`]
/// writes a placeholder header for the expected sample count, [`WavWriter::write_block`] appends
/// mixed blocks, and [`WavWriter::finish`] patches the sizes and rewrites the header as `RF64` when
/// the result is above the WAV limit (docs/04 §7, audit F-17). `write_wav_f32` remains for callers
/// that already hold the whole buffer.
pub fn write_wav_f32(path: &std::path::Path, rate: u32, samples: &[f32]) -> std::io::Result<()> {
    let mut w = WavWriter::begin(path, rate, samples.len() as u64 / 2)?;
    w.write_block(samples)?;
    w.finish()
}

/// Largest frame count a plain WAV can address: `u32` file length minus the header, 8 bytes per
/// stereo float frame.
pub const MAX_WAV_FRAMES: u64 = (u32::MAX as u64 - (PLAIN_HEADER - 8)) / 8;

/// `WAVE_FORMAT_EXTENSIBLE`: a typed sub-format plus an explicit channel mask.
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`, the only sub-format this writer produces.
const SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// Streaming 32-bit float stereo WAV writer (`RF64` above 4 GiB).
///
/// The header layout is chosen from the **expected** frame count, so the file starts with a final
/// header and only its size fields change on [`finish`](Self::finish). A writer dropped without
/// `finish` (an aborted export) therefore leaves a header that under-claims its data (zero bytes),
/// never one that claims samples it does not hold.
#[derive(Debug)]
pub struct WavWriter {
    file: std::io::BufWriter<std::fs::File>,
    rf64: bool,
    frames: u64,
}

/// Byte length of each header, derived from the one header writer below.
/// Plain: `RIFF(4)+size(4)+WAVE(4)+fmt (4)+40(4)+payload(40)+data(4)+size(4) = 68`.
/// RF64 adds `RF64(4)+0xFFFFFFFF(4)+WAVE(4)+ds64(4)+28(4)+payload(28) = 52`-4 before the fmt chunk,
/// and the `RIFF` size field becomes the `RF64` size field, so `68 + 36 = 104`.
const PLAIN_HEADER: u64 = 68;
const RF64_HEADER: u64 = 104;

impl WavWriter {
    /// Open `path` and write the header for `expected_frames` stereo frames.
    ///
    /// Above [`MAX_WAV_FRAMES`] the `RF64` layout is used (a `ds64` chunk carries the 64-bit
    /// sizes); otherwise a plain `RIFF` WAV.
    pub fn begin(
        path: &std::path::Path,
        rate: u32,
        expected_frames: u64,
    ) -> std::io::Result<WavWriter> {
        let rf64 = expected_frames > MAX_WAV_FRAMES;
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        write_header(&mut file, rate, expected_frames.saturating_mul(8), rf64)?;
        Ok(WavWriter {
            file,
            rf64,
            frames: 0,
        })
    }

    /// Append one interleaved stereo block.
    pub fn write_block(&mut self, samples: &[f32]) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(samples.len() * 4);
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.file.write_all(&bytes)?;
        self.frames += (samples.len() / 2) as u64;
        Ok(())
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Patch the size fields with the frames actually written and flush.
    ///
    /// Patch-in-place instead of rewriting the header: the layout is fixed at `begin`, so only two
    /// `u32`/`u64` fields move.
    pub fn finish(mut self) -> std::io::Result<()> {
        use std::io::{Seek, SeekFrom};
        let data = self.frames.saturating_mul(8);
        self.file.flush()?;
        if self.rf64 {
            // `ds64` payload starts at 20: riffSize @20, dataSize @28. The RIFF size of an RF64
            // file is its length minus the first 8 bytes.
            self.file.seek(SeekFrom::Start(20))?;
            self.file
                .write_all(&(RF64_HEADER + data - 8).to_le_bytes())?;
            self.file.write_all(&data.to_le_bytes())?;
        } else {
            self.file.seek(SeekFrom::Start(4))?;
            self.file
                .write_all(&((PLAIN_HEADER + data - 8) as u32).to_le_bytes())?;
            self.file.seek(SeekFrom::Start(PLAIN_HEADER - 4))?;
            self.file.write_all(&(data as u32).to_le_bytes())?;
        }
        self.file.seek(SeekFrom::End(0))?;
        self.file.flush()
    }
}

/// Write the complete header for `data_bytes` of stereo float samples.
fn write_header(
    out: &mut impl std::io::Write,
    rate: u32,
    data_bytes: u64,
    rf64: bool,
) -> std::io::Result<()> {
    if rf64 {
        out.write_all(b"RF64")?;
        out.write_all(&u32::MAX.to_le_bytes())?;
        out.write_all(b"WAVE")?;
        out.write_all(b"ds64")?;
        out.write_all(&28u32.to_le_bytes())?;
        out.write_all(&(RF64_HEADER + data_bytes - 8).to_le_bytes())?;
        out.write_all(&data_bytes.to_le_bytes())?;
        out.write_all(&0u64.to_le_bytes())?; // sample count (unused for PCM/float)
        out.write_all(&0u32.to_le_bytes())?; // size-table length
    } else {
        out.write_all(b"RIFF")?;
        out.write_all(&((PLAIN_HEADER + data_bytes - 8) as u32).to_le_bytes())?;
        out.write_all(b"WAVE")?;
    }
    // `WAVE_FORMAT_EXTENSIBLE` float: an explicit stereo channel mask and a typed sub-format, so
    // every modern muxer (and FFmpeg) reads 32-bit float without guessing from a bare format tag.
    out.write_all(b"fmt ")?;
    out.write_all(&40u32.to_le_bytes())?;
    out.write_all(&WAVE_FORMAT_EXTENSIBLE.to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?; // channels
    out.write_all(&rate.to_le_bytes())?;
    out.write_all(&(rate * 8).to_le_bytes())?; // byte rate: 2 ch x 4 bytes
    out.write_all(&8u16.to_le_bytes())?; // block align
    out.write_all(&32u16.to_le_bytes())?; // bits per sample
    out.write_all(&22u16.to_le_bytes())?; // cbSize
    out.write_all(&32u16.to_le_bytes())?; // valid bits
    out.write_all(&3u32.to_le_bytes())?; // channel mask: FL | FR
    out.write_all(&SUBTYPE_IEEE_FLOAT)?;
    out.write_all(b"data")?;
    if rf64 {
        out.write_all(&u32::MAX.to_le_bytes())
    } else {
        out.write_all(&(data_bytes as u32).to_le_bytes())
    }
}

/// BLAKE3-free, dependency-free stable hash of samples for parity checks (FNV-1a over bits).
pub fn hash_samples(samples: &[f32]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for s in samples {
        for b in s.to_bits().to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use arc_core::engine::{ApplyRequest, Engine};
    use arc_core::{Command, FrameRate};
    use serde_json::json;

    /// Synthetic source: left = sample index / 1e5, right = −left (exact, position-revealing).
    struct Ramp;
    impl SampleSource for Ramp {
        fn read(&mut self, _a: &AssetId, start: i64, dst: &mut [f32]) -> Result<(), String> {
            for (k, fr) in dst.chunks_mut(2).enumerate() {
                let i = start + k as i64;
                let v = if (0..480_000).contains(&i) {
                    i as f32 / 100_000.0
                } else {
                    0.0
                };
                fr[0] = v;
                fr[1] = -v;
            }
            Ok(())
        }
    }

    fn project(extra: serde_json::Value) -> arc_core::model::Project {
        let p = arc_core::model::Project::new(
            "a",
            FrameRate::Fps29_97,
            arc_core::model::Resolution { w: 64, h: 64 },
        );
        let cat = arc_core::StaticCatalog::default();
        let mut e = Engine::new(p, 0, std::sync::Arc::new(cat)).expect("engine");
        let mut cmds = vec![
            json!({"op":"track.add","id":"tr_a1","kind":"audio"}),
            json!({"op":"asset.import","id":"as_m","path":"m.wav","kind":"audio","probe":{"duration":{"num":10,"den":1}}}),
        ];
        if let serde_json::Value::Array(a) = extra {
            cmds.extend(a);
        }
        let cmds: Vec<Command> =
            serde_json::from_value(serde_json::Value::Array(cmds)).expect("cmds");
        e.apply(ApplyRequest {
            commands: cmds,
            ..Default::default()
        })
        .expect("apply");
        (*e.snapshot()).clone()
    }

    #[test]
    fn block_size_independent_parity() {
        let p = project(json!([
            {"op":"timeline.add_clip","id":"cl_1","track":"tr_a1","asset":"as_m","start":"00:00:00:15","duration":"00:00:02:00","source_in":"00:00:01:00"},
            {"op":"timeline.add_clip","id":"cl_2","track":"tr_a1","asset":"as_m","start":"00:00:03:00","duration":"00:00:01:00","speed":{"num":1,"den":2}},
            {"op":"audio.set_gain","clip":"cl_1","gain_db":-6.0},
            {"op":"audio.set_pan","clip":"cl_2","pan":0.4},
            {"op":"audio.set_fades","clip":"cl_1","fade_in":{"num":1,"den":4},"fade_out":{"num":1,"den":3}}
        ]));
        let mut m = Mixer::new(&p);
        let end = m.len_samples();
        let reference = m.render(&mut Ramp, 0, end, 1024).expect("offline");
        for block in [1usize, 64, 128, 441, 4096] {
            let other = m.render(&mut Ramp, 0, end, block).expect("blocks");
            assert_eq!(
                hash_samples(&other),
                hash_samples(&reference),
                "block {block}"
            );
        }
    }

    #[test]
    fn positions_gain_pan_fades_speed() {
        let p = project(json!([
            {"op":"timeline.add_clip","id":"cl_1","track":"tr_a1","asset":"as_m","start":"00:00:00:00","duration":"00:00:01:00","source_in":"00:00:01:00"}
        ]));
        let mut m = Mixer::new(&p);
        // 29.97: 30 frames = 1.001 s = 48048 samples; source_in 1.001 s = 48048
        assert_eq!(m.len_samples(), 48_048);
        let out = m.render(&mut Ramp, 0, 10, 10).expect("r");
        assert!(
            (out[0] - 0.480_48).abs() < 1e-6,
            "timeline sample 0 plays source sample 48048"
        );
        assert!(
            (out[1] + 0.480_48).abs() < 1e-6,
            "right channel, center pan = unity"
        );

        let p = project(json!([
            {"op":"timeline.add_clip","id":"cl_1","track":"tr_a1","asset":"as_m","start":"00:00:00:00","duration":"00:00:01:00","speed":{"num":1,"den":2}},
            {"op":"audio.set_gain","clip":"cl_1","gain_db":-6.020_599_913},
            {"op":"audio.set_pan","clip":"cl_1","pan":-1.0}
        ]));
        let mut m = Mixer::new(&p);
        let out = m.render(&mut Ramp, 0, 4, 4).expect("r");
        // half speed: sample 3 → source 1.5 (interpolated), gain 0.5, hard left √2
        let want = 1.5 / 100_000.0 * 0.5 * std::f32::consts::SQRT_2;
        assert!((out[6] - want).abs() < 1e-9, "{} vs {want}", out[6]);
        assert!(out[7].abs() < 1e-9, "hard left silences the right channel");
    }

    #[test]
    fn fade_out_reaches_silence_at_the_clip_end() {
        let p = project(json!([
            {"op":"timeline.add_clip","id":"cl_f","track":"tr_a1","asset":"as_m","start":"00:00:00:00","duration":"00:00:01:00"},
            {"op":"audio.set_fades","clip":"cl_f","fade_in":{"num":0,"den":1},"fade_out":{"num":1,"den":4}}
        ]));
        let mut m = Mixer::new(&p);
        let end = m.len_samples();
        let out = m.render(&mut Ramp, 0, end, 256).expect("fade");
        assert!(out[out.len() - 1].abs() < 0.01, "last sample is silent");
    }

    #[test]
    fn video_track_embedded_audio_is_mixed() {
        let p = project(json!([
            {"op":"track.add","id":"tr_v1","kind":"video"},
            {"op":"asset.import","id":"as_v","path":"m.mp4","kind":"video","probe":{"duration":{"num":10,"den":1},"audio":{"sample_rate":48000,"channels":2}}},
            {"op":"timeline.add_clip","id":"cl_v","track":"tr_v1","asset":"as_v","start":"00:00:00:00","duration":"00:00:01:00"}
        ]));
        let mut m = Mixer::new(&p);
        assert!(!m.is_empty(), "the video clip contributes audio");
        let out = m.render(&mut Ramp, 0, 4, 4).expect("video audio");
        assert!(out[2].abs() > 0.0, "embedded video audio reached the mix");
    }

    #[test]
    fn wav_writer_header() {
        let dir = std::env::temp_dir().join(format!("arc-audio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let p = dir.join("t.wav");
        write_wav_f32(&p, 48_000, &[0.0, 0.5, -0.5, 1.0]).expect("wav");
        let b = std::fs::read(&p).expect("read");
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(b.len() as u64, PLAIN_HEADER + 16);
        assert_eq!(le32(&b, 4) as u64, b.len() as u64 - 8, "RIFF size");
        assert_eq!(le32(&b, 64) as u32, 16, "data chunk size");
        assert_eq!(&b[68..72], &0.0f32.to_le_bytes(), "first sample");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn le32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
    }
    fn le64(b: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
    }

    /// The size fields must describe exactly the frames written, including when fewer samples
    /// arrive than `begin` was told to expect (an export range shorter than the estimate).
    #[test]
    fn streaming_writer_patches_its_sizes_to_the_frames_written() {
        let dir = std::env::temp_dir().join(format!("arc-audio-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let p = dir.join("s.wav");
        let mut w = WavWriter::begin(&p, 48_000, 100_000).expect("begin");
        w.write_block(&[0.25; 8]).expect("block");
        w.write_block(&[0.5; 4]).expect("block");
        assert_eq!(w.frames(), 6);
        w.finish().expect("finish");
        let b = std::fs::read(&p).expect("read");
        assert_eq!(b.len() as u64, PLAIN_HEADER + 6 * 8);
        assert_eq!(le32(&b, 4) as u64, b.len() as u64 - 8);
        assert_eq!(le32(&b, 64), 48, "6 frames x 8 bytes");
        // Extensible float: tag, 2 channels, 48000 Hz, 32 bits.
        assert_eq!(u16::from_le_bytes([b[20], b[21]]), WAVE_FORMAT_EXTENSIBLE);
        assert_eq!(u16::from_le_bytes([b[22], b[23]]), 2);
        assert_eq!(le32(&b, 24), 48_000);
        assert_eq!(u16::from_le_bytes([b[34], b[35]]), 32);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Above the 32-bit RIFF limit the writer switches to `RF64` and carries the 64-bit sizes in a
    /// `ds64` chunk, so a long export is not silently truncated at 4 GiB (audit F-17).
    #[test]
    #[ignore = "writes a 4 GiB+ file; run with --ignored"]
    fn rf64_carries_sizes_above_four_gigabytes() {
        let dir = std::env::temp_dir().join(format!("arc-audio-rf64-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let p = dir.join("big.wav");
        let frames = MAX_WAV_FRAMES + 1024;
        let mut w = WavWriter::begin(&p, 48_000, frames).expect("begin");
        // 1 MiB of frames per call: the point is the 64-bit size fields, not call granularity.
        let per_block = (1 << 20) / 8;
        let block = vec![0.0f32; per_block * 2];
        let mut written = 0u64;
        while written < frames {
            let n = ((frames - written) as usize).min(per_block);
            w.write_block(&block[..n * 2]).expect("block");
            written += n as u64;
        }
        w.finish().expect("finish");
        let len = std::fs::metadata(&p).expect("meta").len();
        assert_eq!(len, RF64_HEADER + frames * 8);
        let mut head = [0u8; 104];
        use std::io::Read as _;
        std::fs::File::open(&p)
            .expect("open")
            .read_exact(&mut head)
            .expect("head");
        assert_eq!(&head[0..4], b"RF64");
        assert_eq!(&head[12..16], b"ds64");
        assert_eq!(le64(&head, 20), len - 8, "ds64 riffSize");
        assert_eq!(le64(&head, 28), frames * 8, "ds64 dataSize");
        assert_eq!(le32(&head, 4), u32::MAX, "RF64 size placeholder");
        assert_eq!(&head[100..104], &u32::MAX.to_le_bytes(), "data placeholder");
        let _ = std::fs::remove_dir_all(dir);
    }
}
