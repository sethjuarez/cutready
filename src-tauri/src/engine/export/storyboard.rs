//! A review cut uses the storyboard's rows as-is, without the sketch export's
//! title cards, transition holds or narration tail.

use super::*;
use anyhow::{bail, ensure};
use cutready_core::{
    document, models::sketch::StoryboardItem, sketch_edits::parse_duration_seconds,
    visual_document::normalize_visual_to_v2,
};
use std::{
    process::{ChildStdin, Stdio},
    sync::{Mutex, MutexGuard},
};

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPreflight {
    pub title: String,
    pub revision: String,
    pub sketches: Vec<ReviewSketch>,
    pub issues: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSketch {
    section: Option<String>,
    path: String,
    title: String,
    row_count: usize,
    duration_seconds: u64,
    visual_rows: usize,
    narrated_rows: usize,
}

struct ReviewCut {
    report: ReviewPreflight,
    rows: Vec<ReviewRow>,
}

struct ReviewRow {
    label: String,
    seconds: u32,
    picture: Picture,
    audio: Option<Audio>,
    motion_plan: Option<MotionPlan>,
    typing_spots: Vec<TypingSpot>,
}

enum Picture {
    Screenshot(PathBuf),
    Visual(String),
}

struct Audio {
    path: PathBuf,
    start: f64,
    duration: f64,
}

/// Stage the exact bytes we checked. An edit between inspection and Save must
/// invalidate the confirmation; an edit during encoding cannot splice two cuts.
struct Inputs<'a> {
    root: &'a Path,
    work: &'a Path,
    control: &'a ReviewControl,
    revision: Sha256,
}

impl Inputs<'_> {
    fn read(&mut self, relative: &str) -> anyhow::Result<Vec<u8>> {
        let path = project::safe_resolve(self.root, relative)?;
        ensure!(path.is_file(), "File not found");
        let bytes = fs::read(path).context("Cannot read file")?;
        self.revision.update(relative);
        self.revision.update([0]);
        self.revision.update(bytes.len().to_le_bytes());
        self.revision.update(&bytes);
        Ok(bytes)
    }

    fn picture(
        &mut self,
        row: &PlanningRow,
        index: usize,
        label: &str,
        warnings: &mut Vec<String>,
    ) -> anyhow::Result<Picture> {
        let screenshot = row
            .screenshot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let visual = row
            .visual
            .as_ref()
            .filter(|v| !v.as_str().is_some_and(|s| s.trim().is_empty()));
        if let Some(value) = visual {
            let raw = if let Some(path) = value.as_str() {
                let path = path.trim();
                project::safe_resolve(self.root, path)?;
                self.read(path)
                    .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                    .with_context(|| format!("Cannot load '{path}'"))
            } else {
                Ok(value.clone())
            };
            let document = raw.and_then(|v| {
                let doc = normalize_visual_to_v2(&v).map_err(anyhow::Error::msg)?;
                ensure!(animation::elucim_renderer_available(),
                    "The Elucim renderer is missing. Install the renderer or replace the visual with a screenshot.");
                Ok(doc)
            });
            match document {
                Ok(doc) => {
                    ensure!(row.typing_spots.is_empty() && row.motion_plan.is_none(),
                        "Remove the motion plan and typing spots to use this visual, or use a screenshot instead.");
                    let name = format!("visual-{index}.json");
                    fs::write(self.work.join(&name), serde_json::to_vec(&doc)?)?;
                    return Ok(Picture::Visual(name));
                }
                Err(error) if screenshot.is_some() => warnings.push(format!(
                    "{label}: Cannot use the visual ({error:#}). Using the screenshot instead."
                )),
                Err(error) => bail!("Restore or replace the Elucim visual. {error:#}"),
            }
        }
        let path = screenshot.context("Add a screenshot or an Elucim visual.")?;
        let image = self
            .read(path)
            .and_then(|bytes| Ok(image::load_from_memory(&bytes)?))
            .with_context(|| format!("Restore or replace the screenshot '{path}'"))?;
        let staged = self.work.join(format!("screen-{index}.png"));
        image.save(&staged)?;
        Ok(Picture::Screenshot(staged))
    }

    fn audio(&mut self, narration: &NarrationAsset, index: usize) -> anyhow::Result<Audio> {
        let input = self.work.join(format!("source-{index}.audio"));
        fs::write(&input, self.read(&narration.path)?)?;
        // Decode the actual audio stream, not just its container duration or saved metadata.
        let path = self.work.join(format!("audio-{index}.wav"));
        self.control.run(vec![
            "-v".into(),
            "error".into(),
            "-protocol_whitelist".into(),
            "file".into(),
            "-format_whitelist".into(),
            "wav,ogg,mp3,flac,matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,aac".into(),
            "-i".into(),
            input.to_string_lossy().into_owned(),
            "-map".into(),
            "0:a:0".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            path.to_string_lossy().into_owned(),
        ])?;
        let source = probe_media_duration_seconds(&path)?;
        let (start, duration) = effective_narration_timing(
            source,
            narration.leading_silence_ms,
            narration.trailing_silence_ms,
        );
        Ok(Audio {
            path,
            start,
            duration,
        })
    }

    fn row(
        &mut self,
        row: PlanningRow,
        number: usize,
        index: usize,
        label: &str,
        warnings: &mut Vec<String>,
    ) -> anyhow::Result<ReviewRow> {
        let seconds = row
            .duration_seconds
            .or_else(|| parse_duration_seconds(&row.time))
            .filter(|value| *value > 0)
            .context("Set a positive duration in Time, for example 15s.")?;
        let picture = self.picture(&row, index, label, warnings)?;
        let audio = if let Some(narration) = &row.narration {
            validate_narration_fresh(number, &row, narration)?;
            let audio = self.audio(narration, index).with_context(|| {
                format!(
                    "Check the attached narration '{}'. Replace it or detach it to play silently",
                    narration.path
                )
            })?;
            ensure!(
                audio.duration <= f64::from(seconds),
                "Narration lasts {:.2}s. Increase Time to at least {}s or shorten the recording.",
                audio.duration,
                audio.duration.ceil()
            );
            Some(audio)
        } else {
            None
        };
        Ok(ReviewRow {
            label: label.to_string(),
            seconds,
            picture,
            audio,
            motion_plan: row.motion_plan,
            typing_spots: row.typing_spots,
        })
    }
}

fn prepare(
    root: &Path,
    relative_path: &str,
    work: &Path,
    control: &ReviewControl,
) -> anyhow::Result<ReviewCut> {
    let mut inputs = Inputs {
        root,
        work,
        control,
        revision: Sha256::new(),
    };
    inputs.revision.update(root.as_os_str().as_encoded_bytes());
    inputs.revision.update([0]);
    let (board, _) = inputs
        .read(relative_path)
        .and_then(|source| {
            Ok(document::storyboard_from_json(std::str::from_utf8(
                &source,
            )?)?)
        })
        .with_context(|| {
            format!("Cannot read storyboard '{relative_path}'. Restore or repair it")
        })?;
    let mut report = ReviewPreflight {
        title: board.title,
        revision: String::new(),
        sketches: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
    };
    let mut rows = Vec::new();
    let mut index = 0;
    for item in &board.items {
        let section = match item {
            StoryboardItem::Section { title, .. } => Some(title.clone()),
            StoryboardItem::SketchRef { .. } => None,
        };
        for path in item.sketch_paths() {
            control.check()?;
            let sketch = match inputs
                .read(path)
                .and_then(|data| Ok(document::sketch_from_json(std::str::from_utf8(&data)?)?))
            {
                Ok(sketch) => sketch,
                Err(error) => {
                    report.issues.push(format!(
                        "{path}: Restore the sketch or remove its reference from the storyboard. {error:#}"
                    ));
                    continue;
                }
            };
            let label = format!("{} ({path})", sketch.title);
            if sketch.rows.is_empty() {
                report
                    .issues
                    .push(format!("{label}: Add at least one planning row."));
            }
            let mut summary = ReviewSketch {
                section: section.clone(),
                path: path.to_string(),
                title: sketch.title,
                row_count: sketch.rows.len(),
                duration_seconds: 0,
                visual_rows: 0,
                narrated_rows: 0,
            };
            for (i, row) in sketch.rows.into_iter().enumerate() {
                control.check()?;
                index += 1;
                let label = format!("{label}, row {}", i + 1);
                match inputs.row(row, i + 1, index, &label, &mut report.warnings) {
                    Ok(row) => {
                        summary.duration_seconds += u64::from(row.seconds);
                        summary.visual_rows +=
                            usize::from(matches!(row.picture, Picture::Visual(_)));
                        summary.narrated_rows += usize::from(row.audio.is_some());
                        rows.push(row);
                    }
                    Err(error) => report.issues.push(format!("{label}: {error:#}")),
                }
            }
            report.sketches.push(summary);
        }
    }
    if report.sketches.is_empty() && report.issues.is_empty() {
        report
            .issues
            .push("Add a sketch to the storyboard before exporting.".into());
    }
    report.revision = format!("{:x}", inputs.revision.finalize());
    Ok(ReviewCut { report, rows })
}

pub fn inspect(root: &Path, relative_path: &str) -> anyhow::Result<ReviewPreflight> {
    let work = tempfile::tempdir()?;
    let report = prepare(root, relative_path, work.path(), &ReviewControl::default())?.report;
    if report.issues.is_empty() {
        ensure_ffmpeg_available().context("Install FFmpeg to export review videos")?;
        ffmpeg::resolve_ffprobe().context("Install FFprobe to verify the exported video")?;
    }
    Ok(report)
}

impl ReviewRow {
    fn into_segment(self, work: &Path, row_number: usize, fps: u32) -> anyhow::Result<RowSegment> {
        let duration_seconds = f64::from(self.seconds);
        let (image_path, frame_sequence) = match self.picture {
            Picture::Screenshot(path) => (path, None),
            Picture::Visual(path) => {
                let dir = work.join(format!("visual-{row_number}"));
                let manifest = animation::render_visual_frame_manifest(work, &path, &dir, fps)?;
                let sequence = load_visual_frame_sequence_from_manifest(
                    &manifest.manifest_path,
                    &dir,
                    duration_seconds,
                    fps,
                )?;
                let first = sequence
                    .frames
                    .first()
                    .context("The visual has no frames.")?
                    .path
                    .clone();
                (first, (sequence.frames.len() > 1).then_some(sequence))
            }
        };
        let (narration_path, audio_start_seconds, audio_duration_seconds) = match self.audio {
            Some(audio) => (Some(audio.path), audio.start, audio.duration),
            None => (None, 0.0, duration_seconds),
        };
        Ok(RowSegment {
            row_number,
            image_path,
            frame_sequence,
            duration_seconds,
            narration_path,
            audio_start_seconds,
            audio_duration_seconds,
            motion_plan: self.motion_plan,
            typing_spots: self.typing_spots,
        })
    }
}

#[derive(Default)]
struct RunState {
    cancelled: bool,
    published: bool,
    stdin: Option<ChildStdin>,
}

#[derive(Default)]
pub struct ReviewControl(Mutex<RunState>);

impl ReviewControl {
    fn state(&self) -> anyhow::Result<MutexGuard<'_, RunState>> {
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("Review export state is unavailable"))
    }

    pub fn cancel(&self) -> anyhow::Result<bool> {
        let mut state = self.state()?;
        if state.published || state.cancelled {
            return Ok(false);
        }
        state.cancelled = true;
        if let Some(mut input) = state.stdin.take() {
            // Ask just this job's encoder to quit. Even a successful early exit
            // must not make a shortened file eligible for publication.
            if let Err(error) = input.write_all(b"q") {
                tracing::debug!(%error, "Review encoder closed its input before cancellation");
            }
        }
        Ok(true)
    }

    fn check(&self) -> anyhow::Result<()> {
        ensure!(!self.state()?.cancelled, "Review export cancelled");
        Ok(())
    }

    fn run(&self, args: Vec<String>) -> anyhow::Result<()> {
        run_ffmpeg_with(args, |args| {
            let mut state = self.state()?;
            ensure!(!state.cancelled, "Review export cancelled");
            let mut child = ffmpeg::command_for_ffmpeg()?
                .arg("-xerror")
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            state.stdin = child.stdin.take();
            drop(state);
            let output = child.wait_with_output();
            self.state()?.stdin = None;
            Ok(output?)
        })?;
        self.check()
    }
}

fn assemble(
    control: &ReviewControl,
    work: &Path,
    segments: &[PathBuf],
    output: &Path,
    seconds: u64,
    narrated: bool,
) -> anyhow::Result<()> {
    let list = write_concat_list(work, segments)?;
    // AAC priming starts before zero. Keep the first video frame at zero
    // instead of shifting the whole cut forward by one audio packet.
    let mut args = vec![
        "-y".into(),
        "-v".into(),
        "error".into(),
        "-copyts".into(),
        "-f".into(),
        "concat".into(),
        "-i".into(),
        list.to_string_lossy().into_owned(),
        "-t".into(),
        seconds.to_string(),
        "-map".into(),
        "0:v:0".into(),
        "-c:v".into(),
        "copy".into(),
    ];
    if narrated {
        args.extend([
            "-map".into(),
            "0:a:0".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "160k".into(),
            "-af".into(),
            "aresample=async=1:first_pts=0".into(),
        ]);
    }
    args.extend([
        "-movflags".into(),
        "+faststart".into(),
        output.to_string_lossy().into_owned(),
    ]);
    control.run(args)
}

fn verify(output: &Path, seconds: u64, fps: u32, narrated: bool) -> anyhow::Result<()> {
    let probe = ffmpeg::run_ffprobe([
        "-v",
        "error",
        "-count_packets",
        "-show_entries",
        "stream=codec_name,nb_read_packets,start_time,duration:format=duration",
        "-of",
        "json",
        output.to_string_lossy().as_ref(),
    ])?;
    ensure!(
        probe.status.success() && probe.stderr.is_empty(),
        "Could not read the finished MP4."
    );
    let data: serde_json::Value = serde_json::from_slice(&probe.stdout)?;
    let streams = data["streams"].as_array().context("MP4 has no streams.")?;
    let matches_time = |value: &serde_json::Value, expected: f64| {
        value
            .as_str()
            .and_then(|v| v.parse::<f64>().ok())
            .is_some_and(|time| (time - expected).abs() < 0.001)
    };
    let frames = (seconds * u64::from(fps)).to_string();
    ensure!(
        matches_time(&data["format"]["duration"], seconds as f64)
            && streams.iter().any(|s| {
                s["codec_name"] == "h264"
                    && s["nb_read_packets"] == frames
                    && matches_time(&s["start_time"], 0.0)
                    && matches_time(&s["duration"], seconds as f64)
            }),
        "The MP4 is incomplete. Expected {frames} frames over {seconds}s."
    );
    ensure!(
        !narrated
            || streams.iter().any(|s| {
                s["codec_name"] == "aac"
                    && matches_time(&s["start_time"], 0.0)
                    && matches_time(&s["duration"], seconds as f64)
            }),
        "The MP4 narration track is incomplete."
    );
    Ok(())
}

/// `None` means cancellation won the race with publishing the finished video.
pub fn export(
    root: &Path,
    relative_path: &str,
    revision: &str,
    output: &Path,
    control: &ReviewControl,
    mut progress: impl FnMut(SketchVideoExportProgress),
) -> anyhow::Result<Option<SketchVideoExport>> {
    let result = render(
        root,
        relative_path,
        revision,
        output,
        control,
        &mut progress,
    );
    if control.state()?.cancelled {
        Ok(None)
    } else {
        result.map(Some)
    }
}

fn render(
    root: &Path,
    relative_path: &str,
    revision: &str,
    output: &Path,
    control: &ReviewControl,
    progress: &mut impl FnMut(SketchVideoExportProgress),
) -> anyhow::Result<SketchVideoExport> {
    control.check()?;
    ensure!(
        output.is_absolute()
            && output
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("mp4")),
        "Choose an absolute MP4 output path."
    );
    ensure!(
        !output.try_exists()?,
        "That file already exists. Choose a new MP4 name."
    );
    let work = tempfile::tempdir()?;
    emit_progress(
        progress,
        "preparing",
        0,
        1,
        "Checking the storyboard and media",
    );
    let cut = prepare(root, relative_path, work.path(), control)?;
    ensure!(
        cut.report.issues.is_empty(),
        "{}",
        cut.report.issues.join("\n")
    );
    ensure!(
        cut.report.revision == revision,
        "The storyboard, a sketch or its media changed. Check the cut again before exporting."
    );
    let parent = output.parent().context("Choose a folder for the MP4.")?;
    let staged = tempfile::Builder::new()
        .prefix(".cutready-review-")
        .suffix(".mp4")
        .tempfile_in(parent)
        .context("Choose a writable folder for the MP4")?
        .into_temp_path();
    let settings = SketchVideoExportSettings {
        video_encoder: "libx264".into(),
        video_pixel_format: "yuv420p".into(),
        video_crf: "18".into(),
        ..Default::default()
    };
    let row_count = cut.rows.len();
    let total = row_count + 2;
    let seconds = cut.rows.iter().map(|row| u64::from(row.seconds)).sum();
    let narrated = cut.rows.iter().any(|row| row.audio.is_some());
    let mut files = Vec::with_capacity(row_count);
    for (i, row) in cut.rows.into_iter().enumerate() {
        control.check()?;
        let label = row.label.clone();
        emit_progress(progress, "row", i + 1, total, format!("Rendering {label}"));
        control.check()?;
        let path = work.path().join(format!("row-{i}.mp4"));
        row.into_segment(work.path(), i + 1, settings.video_fps)
            .and_then(|segment| {
                render_segment(&segment, &path, work.path(), &settings, &|args| {
                    control.run(args)
                })
            })
            .with_context(|| format!("Cannot render {label}"))?;
        files.push(path);
    }
    emit_progress(
        progress,
        "assembling",
        row_count + 1,
        total,
        "Assembling the MP4",
    );
    assemble(control, work.path(), &files, &staged, seconds, narrated)?;
    emit_progress(
        progress,
        "verifying",
        total,
        total,
        "Checking the finished video",
    );
    control.check()?;
    verify(&staged, seconds, settings.video_fps, narrated)?;
    let mut state = control.state()?;
    ensure!(!state.cancelled, "Review export cancelled");
    // PathPersistError owns the temporary file. Drop it before returning the error.
    staged
        .persist_noclobber(output)
        .map_err(std::io::Error::from)
        .context("Could not save the video. Choose a new MP4 name in a writable folder")?;
    state.published = true;
    drop(state);
    emit_progress(progress, "complete", total, total, "Review video exported");
    Ok(SketchVideoExport {
        path: output.to_string_lossy().into_owned(),
        duration_seconds: seconds as f64,
        row_count,
    })
}
