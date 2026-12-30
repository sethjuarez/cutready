import { Channel, invoke } from "../services/tauri";

export type SketchVideoExportProgress = { phase: string; current: number; total: number; message: string };

export interface ReviewPreflight {
  title: string;
  revision: string;
  sketches: {
    section: string | null;
    path: string;
    title: string;
    rowCount: number;
    durationSeconds: number;
    visualRows: number;
    narratedRows: number;
  }[];
  issues: string[];
  warnings: string[];
}

interface ReviewExportRequest {
  relativePath: string;
  revision: string;
  outputPath: string;
  jobId: string;
}

type VideoExportResult = { path: string; duration_seconds: number; row_count: number };

export type ResolvedDemoInspection = {
  schemaVersion: string;
  title: string;
  canExport: boolean;
  blockingError?: string | null;
  diagnosticCount: number;
  rowCount: number;
  rows: ResolvedDemoRowInspection[];
  diagnostics: ResolvedDemoDiagnostic[];
};
export type ResolvedDemoRowInspection = {
  rowNumber: number;
  stepCount: number;
  segmentCount: number;
  durationSeconds?: number | null;
  mediaAssetCount: number;
  missingAssetCount: number;
  invalidAssetCount: number;
  steps: ResolvedDemoStepInspection[];
};
export type ResolvedDemoStepInspection = {
  id: string;
  title: string;
  description?: string | null;
  targetLabels: string[];
  guideMarkLabels: string[];
  segmentKinds: string[];
};
export type ResolvedDemoDiagnostic = {
  severity: string;
  code: string;
  message: string;
};

export const exportIpc = {
  inspectResolvedDemo: (relativePath: string, rowCount: number, sourceRowIds: string[]) =>
    invoke<ResolvedDemoInspection>("inspect_resolved_demo", { relativePath, rowCount, sourceRowIds }),
  inspectStoryboardVideo: (relativePath: string) =>
    invoke<ReviewPreflight>("inspect_storyboard_video", { relativePath }),
  exportStoryboardVideo: (request: ReviewExportRequest, onProgress: (progress: SketchVideoExportProgress) => void) => {
    const channel = new Channel<SketchVideoExportProgress>();
    channel.onmessage = onProgress;
    return invoke<VideoExportResult | null>("export_storyboard_video", { request, onProgress: channel });
  },
  cancelStoryboardVideo: (jobId: string) => invoke<boolean>("cancel_storyboard_video", { jobId }),
};
