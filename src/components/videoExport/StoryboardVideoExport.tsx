import { useEffect, useRef, useState } from "react";
import { openPath } from "@tauri-apps/plugin-opener";
import { Film } from "lucide-react";
import { save } from "../../dialogs";
import { exportIpc, type ReviewPreflight, type SketchVideoExportProgress } from "../../ipc/export";
import { settledStoryboard } from "../../services/storyboardCut";
import { commandErrorText } from "../../services/tauri";
import { useAppStore } from "../../stores/appStore";
import { useToastStore } from "../../stores/toastStore";
import { formatDuration } from "../../utils/documentMetadata";
import { getStoryboardSketchPaths } from "../../utils/storyboard";
import { Dialog } from "../Dialog";
import { defaultVideoExportName, ensureMp4Extension, VideoExportProgressDialog } from "./VideoExportDialogs";

interface Props {
  path: string;
  projectRoot: string;
  onClose: () => void;
}

function cancelClosedExport(jobId: string) {
  void exportIpc.cancelStoryboardVideo(jobId).catch((err) => {
    useToastStore.getState().show(`Could not cancel review video: ${commandErrorText(err)}`, 7000, "error");
  });
}

export function StoryboardVideoExport({ path, projectRoot, onClose }: Props) {
  const [report, setReport] = useState<ReviewPreflight | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [choosing, setChoosing] = useState(false);
  const [progress, setProgress] = useState<SketchVideoExportProgress | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const job = useRef<{ id: string; started: boolean } | null>(null);
  const show = useToastStore((s) => s.show);

  useEffect(() => {
    let disposed = false;
    async function inspect() {
      const board = await settledStoryboard(path, projectRoot);
      if (disposed) return;
      const checked = await exportIpc.inspectStoryboardVideo(path);
      if (disposed) return;
      const paths = getStoryboardSketchPaths(board);
      if (!checked.issues.length && (paths.length !== checked.sketches.length
        || checked.sketches.some((s, i) => paths[i] !== s.path))) {
        throw new Error("The saved order changed. Reopen the storyboard and check the order before exporting.");
      }
      setReport(checked);
    }
    void inspect().catch((err) => { if (!disposed) setError(commandErrorText(err)); });
    return () => {
      disposed = true;
      if (job.current?.started) cancelClosedExport(job.current.id);
      job.current = null;
    };
  }, [path, projectRoot]);

  async function exportVideo() {
    if (!report || choosing || job.current) return;
    const request = { id: crypto.randomUUID(), started: false };
    job.current = request;
    setChoosing(true);
    try {
      const selected = await save({
        defaultPath: defaultVideoExportName(`${report.title || "storyboard"} review`),
        filters: [{ name: "MP4 Video", extensions: ["mp4"] }],
      });
      if (!selected || job.current !== request) return;
      await settledStoryboard(path, projectRoot);
      if (job.current !== request) return;
      const result = await exportIpc.exportStoryboardVideo({
        relativePath: path,
        revision: report.revision,
        outputPath: ensureMp4Extension(selected),
        jobId: request.id,
      }, (event) => {
        // The first event confirms native registration. A tab closed before
        // that point can't reliably cancel the job until this callback.
        if (job.current === request) setProgress(event);
        else if (!request.started) cancelClosedExport(request.id);
        request.started = true;
      });
      if (job.current !== request) return;
      if (result) {
        show(`Review video exported to ${result.path}`, 7000, "success", {
          label: "Open video",
          onSelect: () => void openPath(result.path).catch((err) => {
            show(`Could not open the saved video: ${commandErrorText(err)}`, 7000, "error");
          }),
        });
        useAppStore.getState().addActivityEntries([{
          id: crypto.randomUUID(), timestamp: new Date(), source: "export", level: "success",
          content: `Exported "${report.title}" as a review video (${formatDuration(result.duration_seconds)}): ${result.path}`,
        }]);
      } else {
        show("Review video export cancelled.", 4000, "info");
      }
      onClose();
    } catch (err) {
      if (job.current === request) setError(commandErrorText(err));
    } finally {
      if (job.current === request) {
        job.current = null;
        setChoosing(false);
        setProgress(null);
      }
    }
  }

  async function cancel() {
    if (!job.current || cancelling) return;
    setCancelling(true);
    try {
      await exportIpc.cancelStoryboardVideo(job.current.id);
    } catch (err) {
      setCancelling(false);
      show(`Could not cancel review video: ${commandErrorText(err)}`, 7000, "error");
    }
  }

  if (progress) {
    return <VideoExportProgressDialog progress={progress} onCancel={cancel} cancelling={cancelling} />;
  }

  const issues = error ? [error] : report?.issues ?? [];
  const ready = report && issues.length === 0;
  const seconds = report?.sketches.reduce((sum, s) => sum + s.durationSeconds, 0) ?? 0;
  const rows = report?.sketches.reduce((sum, s) => sum + s.rowCount, 0) ?? 0;
  const narrated = report?.sketches.reduce((sum, s) => sum + s.narratedRows, 0) ?? 0;

  return (
    <Dialog isOpen onClose={() => { if (!choosing) onClose(); }} width="w-full max-w-lg mx-4" labelledBy="review-title">
      <div className="cr-modal-surface flex max-h-[85vh] flex-col overflow-hidden text-[rgb(var(--color-text))]">
        <div className="flex items-center gap-3 border-b border-[rgb(var(--color-border))] px-5 py-4">
          <Film aria-hidden="true" className="h-5 w-5 shrink-0 text-[rgb(var(--color-accent))]" />
          <h2 id="review-title" className="text-sm font-semibold">Export review video</h2>
          {ready && <span className="ml-auto text-sm font-medium tabular-nums">{formatDuration(seconds)}</span>}
        </div>
        <div className="overflow-y-auto break-words px-5 py-4 text-xs leading-5">
          {issues.length > 0 ? (
            <div role="alert">
              <h3 className="font-semibold">{error ? "Could not export the video" : "Fix these items before exporting"}</h3>
              <ul className="mt-2 space-y-2">
                {issues.map((issue, i) => <li key={i} className="whitespace-pre-line">{issue}</li>)}
              </ul>
            </div>
          ) : !report ? (
            <p role="status">Checking the storyboard, timing and media...</p>
          ) : (
            <>
              <h3 className="mb-1 font-semibold">{report.title || path}</h3>
              <p role="status" className="text-[rgb(var(--color-text-secondary))]">
                {rows} {rows === 1 ? "row" : "rows"} in one 1080p MP4. Each row uses its own duration, with no extra title cards or holds.{" "}
                {narrated === 0 ? "No narration is attached. This video will be silent."
                  : narrated === rows ? "Every row has narration."
                  : `${narrated} of ${rows} rows have narration. The others play silently.`}
              </p>
              <ol className="my-3 divide-y divide-[rgb(var(--color-border))] border-y border-[rgb(var(--color-border))]">
                {report.sketches.map((sketch, i) => (
                  <li key={i} className="flex items-baseline gap-3 py-2.5">
                    <span className="tabular-nums text-[rgb(var(--color-text-secondary))]">{i + 1}</span>
                    <div className="min-w-0 flex-1">
                      <div className="font-medium">{sketch.section && `${sketch.section} / `}{sketch.title || sketch.path}</div>
                      <div className="text-[rgb(var(--color-text-secondary))]">
                        Screenshots {sketch.rowCount - sketch.visualRows} &middot; Visuals {sketch.visualRows} &middot; Narrated {sketch.narratedRows}
                      </div>
                    </div>
                    <span className="tabular-nums">{formatDuration(sketch.durationSeconds)}</span>
                  </li>
                ))}
              </ol>
              {report.warnings.map((warning, i) => <p key={i} className="mb-2">{warning}</p>)}
              <p className="text-[rgb(var(--color-text-secondary))]">Choose a new filename. Existing files won't be replaced.</p>
            </>
          )}
        </div>
        <div className="flex justify-end gap-2 border-t border-[rgb(var(--color-border))] px-5 py-3 text-xs font-medium">
          <button type="button" disabled={choosing} onClick={onClose} className="rounded-lg px-3 py-2 hover:bg-[rgb(var(--color-surface-alt))]">
            {issues.length ? "Close" : "Cancel"}
          </button>
          {ready && (
            <button type="button" disabled={choosing} onClick={exportVideo} className="rounded-lg bg-[rgb(var(--color-accent))] px-3 py-2 text-[rgb(var(--color-accent-fg))] hover:bg-[rgb(var(--color-accent-hover))] disabled:opacity-50">
              Save MP4...
            </button>
          )}
        </div>
      </div>
    </Dialog>
  );
}
