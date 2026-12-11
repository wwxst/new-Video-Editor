//! The export job (docs/03 §7, docs/04 §7): runs in its own process (`arcline-cli render`),
//! reading a document snapshot, so a crash fails the job and never the editing session.
//!
//! plan_frame → in-process libav decode → GPU compositor → encoder; audio is mixed once by the
//! same mixer as playback and muxed by the encoder.

use arc_audio::{Mixer, SampleSource};
use arc_core::ids::AssetId;
use arc_core::model::{Project, Resolution};
use arc_core::time::Round;
use arc_media::encode::{AudioInput, EncodeSpec, Encoder, VideoCodec};
use arc_media::{AudioDecoder, VideoDecoder};
use arc_render::plan::{SourcePlan, frame_count, plan_frame};
use arc_render::{DrawItem, DrawLayer, Image, Renderer};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ExportSpec {
    pub output: PathBuf,
    pub codec: VideoCodec,
    /// Timeline frame range [from, to); defaults to the whole sequence.
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// Base directory for relative asset paths (the project folder).
    pub media_root: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportReport {
    pub output: String,
    pub encoder: String,
    pub codec: VideoCodec,
    pub frames: u64,
    pub frame_rate: String,
    pub resolution: [u32; 2],
    pub duration: String,
    pub audio: Option<String>,
    pub renderer: RendererInfo,
    /// Identity of the FFmpeg this export actually used (spec §4.5).
    pub ffmpeg: arc_media::libav::RuntimeReport,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RendererInfo {
    pub version: String,
    pub adapter: String,
    /// BLAKE3 of the compositor shader source; changes whenever rendering math changes (docs/03 §9).
    pub shader_hash: String,
}

/// width, height, RGBA8 pixels
type DecodedFrame = Arc<(u32, u32, Vec<u8>)>;

pub(crate) fn resolve(root: &Path, p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

struct AudioSources<'a> {
    project: &'a Project,
    root: &'a Path,
    rate: u32,
    decoders: HashMap<AssetId, Option<AudioDecoder>>,
    warnings: Vec<String>,
}

impl SampleSource for AudioSources<'_> {
    fn read(&mut self, asset: &AssetId, start: i64, dst: &mut [f32]) -> Result<(), String> {
        let (project, root, rate) = (self.project, self.root, self.rate);
        let warnings = &mut self.warnings;
        let dec = self.decoders.entry(asset.clone()).or_insert_with(|| {
            let a = project.assets.get(asset)?;
            match AudioDecoder::open(&resolve(root, &a.path), rate) {
                Ok(d) => Some(d),
                Err(e) => {
                    warnings.push(format!("audio for {asset} unavailable: {e}"));
                    None
                }
            }
        });
        match dec {
            Some(d) => d.read(start, dst).map(|_| ()).map_err(|e| e.to_string()),
            None => {
                dst.fill(0.0);
                Ok(())
            }
        }
    }
}

/// Render a project snapshot to a file. `progress(done, total)` is called after every frame.
pub fn export(
    project: &Project,
    spec: &ExportSpec,
    mut progress: impl FnMut(u64, u64),
) -> Result<ExportReport, String> {
    let seq = project.sequence().ok_or("project has no sequence")?;
    let rate = seq.frame_rate();
    let Resolution { w, h } = seq.resolution;
    let total = frame_count(project);
    let from = spec.from.unwrap_or(0).clamp(0, total);
    let to = spec.to.unwrap_or(total).clamp(from, total);
    if to <= from {
        return Err("nothing to render: the range is empty".into());
    }
    let mut warnings = Vec::new();

    // audio first: one offline pass of the shared mixer, written to a temp WAV
    let mut mixer = Mixer::new(project);
    let tmp_dir = spec
        .output
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let wav = tmp_dir.join(format!(
        ".{}.audio.wav",
        spec.output
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("export")
    ));
    let audio = if mixer.is_empty() {
        AudioInput::None
    } else {
        let sr = mixer.sample_rate();
        let s0 = arc_core::time::sample_index(rate.time_of_frame(from), sr, Round::Nearest)
            .map_err(|e| e.to_string())?;
        let s1 = arc_core::time::sample_index(rate.time_of_frame(to), sr, Round::Nearest)
            .map_err(|e| e.to_string())?;
        let mut src = AudioSources {
            project,
            root: &spec.media_root,
            rate: sr,
            decoders: HashMap::new(),
            warnings: Vec::new(),
        };
        // Stream the mix: a full-length sequence at 48 kHz stereo float is several GiB, which the
        // old whole-buffer `Mixer::render` held in RAM and wrote through a 32-bit WAV size field
        // (audit F-17). The mixer's block parity contract makes streaming bit-identical.
        write_mix(&wav, &mut mixer, &mut src, s0, s1)?;
        warnings.append(&mut src.warnings);
        AudioInput::Wav(wav.clone())
    };

    let mut renderer = Renderer::new_headless().map_err(|e| e.to_string())?;
    let mut encoder = Encoder::start(EncodeSpec {
        width: w,
        height: h,
        frame_rate: rate.rate(),
        codec: spec.codec,
        audio,
        output: spec.output.clone(),
    })
    .map_err(|e| e.to_string())?;

    let mut decoders: HashMap<AssetId, Option<VideoDecoder>> = HashMap::new();
    let mut unsupported = Vec::new();
    // Rasterised titles live across the whole export: the same caption is one image, not one per
    // frame. The size depends only on the canvas and the text, both fixed for this job.
    let mut titles: HashMap<(String, u32), DecodedFrame> = HashMap::new();
    for f in from..to {
        let plan = plan_frame(project, f);
        // decode every source this frame needs, one entry per planned item
        let mut sources: Vec<Vec<Option<DecodedFrame>>> = Vec::with_capacity(plan.len());
        for layer in &plan {
            let mut row = Vec::with_capacity(layer.items.len());
            for item in &layer.items {
                let decoded = match &item.source {
                    SourcePlan::Media { asset, time } => {
                        let dec = decoders.entry(asset.clone()).or_insert_with(|| {
                            let a = project.assets.get(asset)?;
                            match VideoDecoder::open(&resolve(&spec.media_root, &a.path)) {
                                Ok(d) => Some(d),
                                Err(e) => {
                                    warnings.push(format!("video for {asset} unavailable: {e}"));
                                    None
                                }
                            }
                        });
                        // Match the viewer/thumbnail frame selection: the frame displayed at the
                        // planned source time, not a half-frame-biased seek target.
                        match dec.as_mut().map(|d| d.frame_displayed_at(*time)) {
                            Some(Ok(fr)) => Some(Arc::new((fr.width, fr.height, fr.rgba.to_vec()))),
                            Some(Err(e)) => {
                                warnings.push(format!("frame {f}: {asset} at {time}: {e}"));
                                None
                            }
                            None => None,
                        }
                    }
                    SourcePlan::Title { text, style } => {
                        let px = arc_render::geometry::title_px(h as f64);
                        let key = (format!("{text}\u{0}{style}"), px as u32);
                        Some(
                            titles
                                .entry(key)
                                .or_insert_with(|| match arc_render::text::rasterize(text, px) {
                                    Some(t) => Arc::new((t.width, t.height, t.rgba)),
                                    None => Arc::new((1, 1, vec![0u8, 0, 0, 0])),
                                })
                                .clone(),
                        )
                    }
                };
                row.push(decoded);
            }
            sources.push(row);
        }
        let layers: Vec<DrawLayer<'_>> = plan
            .iter()
            .zip(&sources)
            .map(|(layer, row)| DrawLayer {
                opacity: layer.opacity,
                items: layer
                    .items
                    .iter()
                    .zip(row)
                    .filter_map(|(item, src)| {
                        let (fw, fh, px) = src.as_ref()?.as_ref();
                        let image = Image {
                            width: *fw,
                            height: *fh,
                            rgba: px,
                        };
                        Some(match &item.source {
                            SourcePlan::Title { style, .. } => {
                                let base = arc_render::geometry::title_transform(
                                    style,
                                    (*fw, *fh),
                                    w as f64,
                                    h as f64,
                                );
                                let mut title = DrawItem::title_from_plan(item, image);
                                title.transform =
                                    arc_render::geometry::compose_title(&base, &item.transform);
                                title
                            }
                            SourcePlan::Media { .. } => DrawItem::from_plan(item, image),
                        })
                    })
                    .collect(),
            })
            .collect();
        let (pixels, rep) = renderer
            .render(w, h, [0.0, 0.0, 0.0, 1.0], &layers)
            .map_err(|e| e.to_string())?;
        for e in rep.unsupported_effects {
            if !unsupported.contains(&e) {
                unsupported.push(e);
            }
        }
        encoder.write_frame(&pixels).map_err(|e| e.to_string())?;
        progress((f - from + 1) as u64, (to - from) as u64);
    }
    let enc = encoder.finish().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&wav);
    for e in &unsupported {
        warnings.push(format!(
            "effect {e} has no GPU implementation yet; passed through"
        ));
    }
    warnings.dedup();
    let duration = rate.time_of_frame(to - from);
    let mut ffmpeg = arc_media::libav::runtime_report();
    ffmpeg.override_used |= arc_media::tools::override_used();
    Ok(ExportReport {
        output: spec.output.display().to_string(),
        encoder: enc.encoder,
        codec: enc.codec,
        frames: enc.frames,
        frame_rate: rate.wire(),
        resolution: [w, h],
        duration: rate.time_to_timecode(duration),
        audio: enc.audio_codec,
        renderer: RendererInfo {
            version: env!("CARGO_PKG_VERSION").into(),
            adapter: renderer.adapter_info().to_string(),
            shader_hash: shader_hash(),
        },
        ffmpeg,
        warnings,
    })
}

fn shader_hash() -> String {
    let src = include_str!("../../arc-render/src/shaders/compositor.wgsl");
    blake3::hash(src.as_bytes()).to_hex()[..16].to_string()
}

/// One second of mixed audio at 48 kHz stereo, in frames. The export's WAV is written a second at a
/// time: the size no longer depends on how long the sequence is.
const MIX_BLOCK_FRAMES: usize = 48_000;

/// Render `[s0, s1)` of the mix straight into the WAV file, one block at a time.
///
/// [`Mixer::process`] computes every sample from its index alone (`block_size_independent_parity`),
/// so streaming produces the same bytes as one large render while holding one block in memory.
fn write_mix(
    path: &Path,
    mixer: &mut Mixer,
    source: &mut AudioSources<'_>,
    s0: i64,
    s1: i64,
) -> Result<(), String> {
    let frames = (s1 - s0).max(0) as u64;
    let mut wav = arc_audio::WavWriter::begin(path, mixer.sample_rate(), frames)
        .map_err(|e| format!("write audio: {e}"))?;
    let mut block = vec![0.0f32; MIX_BLOCK_FRAMES * 2];
    let mut pos = s0;
    while pos < s1 {
        let n = ((s1 - pos) as usize).min(MIX_BLOCK_FRAMES);
        mixer
            .process(source, pos, &mut block[..n * 2])
            .map_err(|e| format!("mix audio: {e}"))?;
        wav.write_block(&block[..n * 2])
            .map_err(|e| format!("write audio: {e}"))?;
        pos += n as i64;
    }
    wav.finish().map_err(|e| format!("write audio: {e}"))
}
