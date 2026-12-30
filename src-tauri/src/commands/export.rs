//! Tauri commands for the export engine.

use std::sync::{Arc, Mutex};

use tauri::{Manager, State};
use tauri_plugin_auditaur::auditaur_command;

use super::{cmd_err, CmdError};
use crate::engine::export::storyboard::{self, ReviewControl, ReviewPreflight};
use crate::{
    engine::{export, word_export},
    AppState,
};

fn project_root(state: &AppState) -> Result<std::path::PathBuf, String> {
    let current = state.current_project.lock().map_err(|e| e.to_string())?;
    current
        .as_ref()
        .map(|p| std::path::PathBuf::from(&p.root))
        .ok_or_else(|| "No project open".to_string())
}

#[derive(Default)]
pub struct ReviewVideoState(Mutex<Option<(String, Arc<ReviewControl>)>>);

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewVideoRequest {
    relative_path: String,
    revision: String,
    output_path: std::path::PathBuf,
    job_id: String,
}

#[auditaur_command(skip_all, err)]
pub async fn inspect_storyboard_video(
    relative_path: String,
    state: State<'_, AppState>,
) -> Result<ReviewPreflight, CmdError> {
    let root = project_root(&state).map_err(cmd_err)?;
    tokio::task::spawn_blocking(move || storyboard::inspect(&root, &relative_path))
        .await
        .map_err(cmd_err)?
        .map_err(|error| CmdError::failed(format!("{error:#}")))
}

#[auditaur_command(skip_all, err)]
pub async fn cancel_storyboard_video(
    job_id: String,
    review: State<'_, ReviewVideoState>,
) -> Result<bool, CmdError> {
    let active = review.0.lock().map_err(cmd_err)?;
    match active.as_ref() {
        Some((id, control)) if id == &job_id => control.cancel().map_err(cmd_err),
        _ => Ok(false),
    }
}

#[auditaur_command(skip_all, err)]
pub async fn export_storyboard_video(
    request: ReviewVideoRequest,
    on_progress: tauri::ipc::Channel<export::SketchVideoExportProgress>,
    state: State<'_, AppState>,
    review: State<'_, ReviewVideoState>,
) -> Result<Option<export::SketchVideoExport>, CmdError> {
    let root = project_root(&state).map_err(cmd_err)?;
    let control = Arc::new(ReviewControl::default());
    {
        let mut active = review.0.lock().map_err(cmd_err)?;
        if active.is_some() {
            return Err(CmdError::failed(
                "A review video is already being exported.",
            ));
        }
        *active = Some((request.job_id, Arc::clone(&control)));
    }
    let result = tokio::task::spawn_blocking(move || {
        storyboard::export(
            &root,
            &request.relative_path,
            &request.revision,
            &request.output_path,
            &control,
            |event| {
                if let Err(error) = on_progress.send(event) {
                    tracing::warn!(%error, "Lost the review video progress channel");
                    if let Err(error) = control.cancel() {
                        tracing::error!(%error, "Unable to cancel the review export");
                    }
                }
            },
        )
    })
    .await;
    *review.0.lock().map_err(cmd_err)? = None;
    result
        .map_err(cmd_err)?
        .map_err(|error| CmdError::failed(format!("{error:#}")))
}

fn app_data_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))
}

#[auditaur_command(skip_all, err)]
pub async fn export_markdown_to_word(
    markdown: String,
    output_path: String,
    orientation: word_export::WordOrientation,
    max_image_width_px: u32,
    state: State<'_, AppState>,
) -> Result<word_export::WordExportReport, String> {
    let root = project_root(&state)?;
    tokio::task::spawn_blocking(move || {
        word_export::export_markdown_to_word(
            &root,
            &markdown,
            std::path::Path::new(&output_path),
            orientation,
            max_image_width_px,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[allow(clippy::too_many_arguments)]
#[auditaur_command(skip_all, err)]
pub async fn export_sketch_video(
    relative_path: String,
    output_path: Option<String>,
    settings: Option<export::SketchVideoExportSettings>,
    on_progress: tauri::ipc::Channel<export::SketchVideoExportProgress>,
    state: State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<export::SketchVideoExport, String> {
    let root = project_root(&state)?;
    let app_data_dir = app_data_dir(&app)?;
    let output_path = output_path.map(std::path::PathBuf::from);
    let settings = settings.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let result = export::export_sketch_video_with_progress(
            &root,
            &app_data_dir,
            &relative_path,
            output_path.as_deref(),
            settings,
            |event| {
                if let Err(error) = on_progress.send(event) {
                    tracing::warn!(
                        target: "cutready::export",
                        error = %error,
                        "could not send sketch video export progress"
                    );
                }
            },
        );
        if let Err(error) = &result {
            let _ = on_progress.send(export::SketchVideoExportProgress {
                phase: "failed".to_string(),
                current: 0,
                total: 1,
                message: error.to_string(),
            });
        }
        result
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[auditaur_command(skip_all, err)]
pub async fn inspect_resolved_demo(
    relative_path: String,
    row_count: usize,
    source_row_ids: Option<Vec<String>>,
    state: State<'_, AppState>,
) -> Result<export::ResolvedDemoInspection, CmdError> {
    let root = project_root(&state).map_err(cmd_err)?;
    tokio::task::spawn_blocking(move || {
        export::inspect_resolved_demo(&root, &relative_path, row_count, source_row_ids.as_deref())
    })
    .await
    .map_err(cmd_err)?
    .map_err(|e| CmdError::failed(format!("{e:#}")))
}

#[auditaur_command(skip_all, err)]
pub async fn import_background_music(
    source_path: String,
    app: tauri::AppHandle,
) -> Result<export::BackgroundMusicTrack, String> {
    let app_data_dir = app_data_dir(&app)?;
    tokio::task::spawn_blocking(move || {
        export::import_background_music(&app_data_dir, &source_path)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[auditaur_command(skip_all, err)]
pub async fn preview_background_music_mix(
    settings: export::BackgroundMusicPreviewSettings,
    app: tauri::AppHandle,
) -> Result<export::BackgroundMusicPreview, String> {
    let app_data_dir = app_data_dir(&app)?;
    tokio::task::spawn_blocking(move || {
        export::render_background_music_preview(&app_data_dir, settings)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[auditaur_command(skip_all, err)]
pub async fn delete_background_music(
    relative_path: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let app_data_dir = app_data_dir(&app)?;
    tokio::task::spawn_blocking(move || {
        export::delete_background_music(&app_data_dir, &relative_path)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}
