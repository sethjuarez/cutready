use super::*;
use crate::engine::document_writer;
use cutready_core::models::sketch::Storyboard;
use image::{Rgb, RgbImage};

fn board(root: &Path, items: Vec<StoryboardItem>) {
    let mut board = Storyboard::new("Review", Utc::now());
    board.items = items;
    document_writer::replace_storyboard(root, &root.join("cut.sb"), &board).unwrap();
}

fn loose(path: &str) -> StoryboardItem {
    StoryboardItem::SketchRef { path: path.into() }
}

fn sketch(root: &Path, path: &str, rows: Vec<PlanningRow>) {
    let mut sketch = Sketch::new(path, Utc::now());
    sketch.rows = rows;
    document_writer::replace_sketch(root, &root.join(path), &sketch).unwrap();
}

fn screen(root: &Path, color: u8) {
    RgbImage::from_pixel(160, 90, Rgb([color, 90, 160]))
        .save(root.join("screen.png"))
        .unwrap();
}

fn assert_no_staged_video(root: &Path) {
    assert!(!fs::read_dir(root).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".cutready-review-")));
}

fn row() -> PlanningRow {
    let mut row = PlanningRow::new();
    row.screenshot = Some("screen.png".into());
    row.time = "1s".into();
    row
}

#[test]
fn cut_keeps_sections_loose_sketches_duplicates_and_authored_durations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    screen(root, 10);
    let mut first = row();
    first.time = "2:30".into();
    first.duration_seconds = Some(25);
    first.visual = Some(".cutready/visuals/missing.json".into());
    let mut second = row();
    second.time = "0:00".into();
    second.duration_seconds = Some(20);
    sketch(root, "validate.sk", vec![first]);
    sketch(root, "plan.sk", vec![second, row()]);
    board(
        root,
        vec![
            StoryboardItem::Section {
                title: "Start".into(),
                description: String::new(),
                sketches: vec!["validate.sk".into(), "plan.sk".into()],
            },
            loose("validate.sk"),
        ],
    );
    let work = tempfile::tempdir().unwrap();
    let cut = prepare(root, "cut.sb", work.path(), &ReviewControl::default()).unwrap();
    assert!(cut.report.issues.is_empty(), "{:?}", cut.report.issues);
    assert_eq!(cut.report.warnings.len(), 2);
    assert!(cut.report.warnings[0].contains("Using the screenshot"));
    assert_eq!(
        cut.report
            .sketches
            .iter()
            .map(|s| (s.section.as_deref(), s.path.as_str(), s.duration_seconds))
            .collect::<Vec<_>>(),
        [
            (Some("Start"), "validate.sk", 25),
            (Some("Start"), "plan.sk", 21),
            (None, "validate.sk", 25)
        ]
    );
    assert_eq!(
        cut.rows.iter().map(|r| r.seconds).collect::<Vec<_>>(),
        [25, 20, 1, 25]
    );
    assert!(cut.rows.iter().all(|r| r.audio.is_none()));
}

#[test]
fn preflight_names_missing_sketches_and_bad_rows_and_never_renders_the_good_subset() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    screen(root, 40);
    fs::write(root.join("broken.png"), b"not a picture").unwrap();
    let mut bad = row();
    bad.screenshot = Some("broken.png".into());
    let mut untimed = row();
    untimed.time.clear();
    let mut outside = row();
    outside.screenshot = Some("../other-project/screen.png".into());
    sketch(root, "intro.sk", vec![row(), bad, untimed, outside]);
    board(root, vec![loose("intro.sk"), loose("gone.sk")]);
    let checked = inspect(root, "cut.sb").unwrap();
    let issues = checked.issues.join("\n");
    assert!(issues.contains("intro.sk), row 2: Restore or replace the screenshot 'broken.png'"));
    assert!(issues.contains("row 3: Set a positive duration"));
    assert!(issues.contains("row 4:") && issues.contains("other-project"));
    assert!(issues.contains("gone.sk: Restore the sketch"));
    let dest = root.join("review.mp4");
    let error = export(
        root,
        "cut.sb",
        &checked.revision,
        &dest,
        &ReviewControl::default(),
        |event| {
            assert_eq!(event.phase, "preparing");
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("gone.sk"));
    assert!(!dest.exists());
}

#[test]
fn changed_sources_cancellation_and_name_collisions_publish_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    screen(root, 40);
    sketch(root, "one.sk", vec![row()]);
    board(root, vec![loose("one.sk")]);
    let work = tempfile::tempdir().unwrap();
    let control = ReviewControl::default();
    let revision = prepare(root, "cut.sb", work.path(), &control)
        .unwrap()
        .report
        .revision;
    let dest = root.join("review.mp4");
    screen(root, 70);
    let changed = export(root, "cut.sb", &revision, &dest, &control, |_| {}).unwrap_err();
    assert!(changed.to_string().contains("changed"));
    assert!(!dest.exists());
    screen(root, 40);
    fs::write(&dest, b"keep this file").unwrap();
    let existing = export(root, "cut.sb", &revision, &dest, &control, |_| {}).unwrap_err();
    assert!(existing.to_string().contains("already exists"));
    assert_eq!(fs::read(&dest).unwrap(), b"keep this file");
    let cancelled = root.join("cancelled.mp4");
    let result = export(root, "cut.sb", &revision, &cancelled, &control, |event| {
        if event.phase == "row" {
            assert!(control.cancel().unwrap());
        }
    })
    .unwrap();
    assert!(result.is_none());
    assert!(!cancelled.exists());
    assert_no_staged_video(root);
}

#[test]
fn visual_only_cut_cannot_overwrite_a_file_created_during_render() {
    if ensure_ffmpeg_available().is_err() || ffmpeg::resolve_ffprobe().is_err() {
        eprintln!("Skipping review render test: FFmpeg and FFprobe are required");
        return;
    }
    if !animation::elucim_renderer_available() {
        eprintln!("{}", animation::ELUCIM_RENDERER_SKIP_MESSAGE);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut visual = row();
    visual.screenshot = None;
    visual.visual = Some(serde_json::json!({
        "version": "2.0",
        "scene": {"type": "player", "fps": 30, "width": 160, "height": 90, "children": ["box"]},
        "elements": {"box": {"id": "box", "type": "rect", "props": {
            "x": 0, "y": 0, "width": 80, "height": 45, "fill": "$accent"
        }}},
        "timelines": {"intro": {"id": "intro", "duration": 3, "tracks": []}},
        "stateMachines": {"main": {
            "id": "main", "entry": "play", "states": {"play": {"timeline": "intro"}},
            "transitions": [{"id": "start", "from": "entry", "to": "play", "trigger": "onStart"}]
        }},
        "defaultStateMachine": "main"
    }));
    sketch(root, "intro.sk", vec![visual]);
    board(root, vec![loose("intro.sk")]);
    let checked = inspect(root, "cut.sb").unwrap();
    assert!(checked.issues.is_empty(), "{:?}", checked.issues);
    assert_eq!(checked.sketches[0].visual_rows, 1);
    let dest = root.join("review.mp4");
    let error = export(
        root,
        "cut.sb",
        &checked.revision,
        &dest,
        &ReviewControl::default(),
        |event| {
            if event.phase == "verifying" {
                fs::write(&dest, b"saved elsewhere").unwrap();
            }
        },
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("Could not save the video"),
        "{error:#}"
    );
    assert_eq!(fs::read(&dest).unwrap(), b"saved elsewhere");
    assert_no_staged_video(root);
}

#[test]
fn narration_is_checked_and_plays_only_in_its_row_when_ffmpeg_is_available() {
    if ensure_ffmpeg_available().is_err() || ffmpeg::resolve_ffprobe().is_err() {
        eprintln!("Skipping review audio test: FFmpeg and FFprobe are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    screen(root, 100);
    let audio = root.join("sample.wav");
    let mut narrated = row();
    narrated.narration = Some(NarrationAsset {
        path: "sample.wav".into(),
        source_text: String::new(),
        source_text_hash: String::new(),
        narrative_text: None,
        narrative_text_hash: None,
        mime_type: "audio/wav".into(),
        duration_ms: Some(100),
        leading_silence_ms: None,
        trailing_silence_ms: None,
        silence_threshold_db: None,
        byte_size: 0,
        recorded_at: Utc::now(),
    });
    sketch(root, "voice.sk", vec![row(), narrated, row()]);
    board(root, vec![loose("voice.sk")]);
    fs::write(&audio, b"unreadable").unwrap();
    let issues = inspect(root, "cut.sb").unwrap().issues;
    assert!(issues[0].contains("row 2: Check the attached narration 'sample.wav'"));
    let tone = |duration: &str| {
        run_ffmpeg(vec![
            "-y".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("sine=frequency=440:duration={duration}"),
            audio.to_string_lossy().into_owned(),
        ])
        .unwrap();
    };
    tone("1.5");
    let issues = inspect(root, "cut.sb").unwrap().issues;
    assert!(issues[0].contains("Increase Time to at least 2s"));
    tone("0.5");
    let checked = inspect(root, "cut.sb").unwrap();
    assert!(checked.issues.is_empty(), "{:?}", checked.issues);
    assert_eq!(checked.sketches[0].narrated_rows, 1);
    let dest = root.join("mixed.mp4");
    let control = ReviewControl::default();
    let result = export(root, "cut.sb", &checked.revision, &dest, &control, |_| {})
        .unwrap()
        .unwrap();
    assert_eq!(result.duration_seconds, 3.0);
    assert!(!control.cancel().unwrap());
    let pcm = ffmpeg::run_ffmpeg([
        "-v",
        "error",
        "-i",
        &result.path,
        "-map",
        "0:a:0",
        "-ar",
        "8000",
        "-ac",
        "1",
        "-f",
        "s16le",
        "-",
    ])
    .unwrap();
    assert!(pcm.status.success());
    let peak = |start: usize| {
        pcm.stdout[start * 2..(start + 1600) * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes(*sample).unsigned_abs())
            .max()
            .unwrap()
    };
    assert!(peak(2000) < 10);
    assert!(peak(8800) > 500);
    assert!(peak(13600) < 10);
    assert!(peak(17600) < 10);
}
