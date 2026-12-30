import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { StoryboardView } from "../components/StoryboardView";
import { StoryboardVideoExport } from "../components/videoExport/StoryboardVideoExport";
import * as dialogs from "../dialogs";
import { exportIpc, type ReviewPreflight } from "../ipc/export";
import { useAppStore } from "../stores/appStore";
import { registerEditorFlush } from "../stores/workspaceHelpers";
import type { Sketch, SketchSummary, Storyboard, StoryboardItem } from "../types/sketch";

const mockInvoke = vi.fn();
const mockRunBackgroundAgentAction = vi.fn();

vi.mock("@tauri-apps/api/core", async () => ({
  invoke: (await import("./versionedInvoke")).versionedInvoke((...args: unknown[]) => mockInvoke(...args)),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));

vi.mock("../utils/exportToWord", () => ({
  exportStoryboardToWord: vi.fn(),
}));

vi.mock("../utils/exportToPowerPoint", () => ({
  exportStoryboardToPowerPoint: vi.fn(),
}));

vi.mock("../hooks/useBackgroundAgentAction", () => ({
  useBackgroundAgentAction: () => mockRunBackgroundAgentAction,
}));

function activeStoryboard(description = "Original description", locked = false, items: StoryboardItem[] = []): Storyboard {
  return {
    title: "Demo Storyboard",
    description,
    locked,
    items,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
  };
}

function sketchSummary(title: string, path: string, row_count = 0): SketchSummary {
  return {
    title,
    path,
    row_count,
    state: "draft",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
  };
}

function fullSketch(title: string): Sketch {
  return {
    title,
    description: "Sketch description",
    state: "draft",
    rows: [{
      time: "~0:20",
      narrative: "Contained narrative",
      demo_actions: "Contained action",
      screenshot: null,
    }],
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
  };
}

const settle = async () => {
  for (let i = 0; i < 10; i += 1) await Promise.resolve();
};

describe("StoryboardView", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    mockInvoke.mockImplementation((command: string) => {
      if (command === "update_storyboard") return Promise.resolve();
      if (command === "get_storyboard") return Promise.resolve(activeStoryboard("Updated description"));
      if (command === "set_storyboard_lock") return Promise.resolve(activeStoryboard("Original description", true));
      if (command === "list_storyboards") return Promise.resolve([]);
      if (/storyboard/.test(command)) return Promise.resolve(activeStoryboard());
      return Promise.resolve([]);
    });
    useAppStore.setState({
      activeStoryboardPath: "demo.sb",
      activeStoryboard: activeStoryboard(),
      sketches: [],
      currentProject: null,
    });
  });

  afterEach(() => {
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.clearAllMocks();
  });

  it("debounces storyboard description saves while typing", async () => {
    render(<StoryboardView />);

    fireEvent.click(screen.getByText("Original description"));
    const textarea = screen.getByPlaceholderText("Describe this storyboard...");
    textarea.focus();
    const fullDescription = "Updated description with enough words to catch remount regressions.";
    for (let i = 1; i <= fullDescription.length; i++) {
      fireEvent.change(textarea, { target: { value: fullDescription.slice(0, i) } });
      expect(document.activeElement).toBe(textarea);
    }

    expect(mockInvoke).not.toHaveBeenCalledWith(
      "update_storyboard",
      expect.objectContaining({ description: fullDescription }),
    );

    act(() => {
      vi.advanceTimersByTime(799);
    });
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "update_storyboard",
      expect.objectContaining({ description: fullDescription }),
    );

    await act(async () => {
      vi.advanceTimersByTime(1);
      await settle();
    });
    expect(mockInvoke).toHaveBeenCalledWith(
      "update_storyboard",
      expect.objectContaining({
        relativePath: "demo.sb",
        description: fullDescription,
      }),
    );
  });

  it("does not overwrite local typing when storyboard store updates during edit", async () => {
    render(<StoryboardView />);

    fireEvent.click(screen.getByText("Original description"));
    const textarea = screen.getByPlaceholderText("Describe this storyboard...") as HTMLTextAreaElement;
    act(() => {
      fireEvent.change(textarea, { target: { value: "Local draft in progress" } });
    });

    act(() => {
      useAppStore.setState({
        activeStoryboard: activeStoryboard("External backend refresh"),
      });
    });

    expect(textarea.value).toBe("Local draft in progress");
    expect(document.activeElement).toBe(textarea);

    await act(async () => {
      vi.advanceTimersByTime(800);
      await settle();
    });
  });

  it("prevents storyboard edits when locked and unlocks through the header button", async () => {
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Locked description", true),
    });

    render(<StoryboardView />);

    expect(screen.queryByText("New Sketch")).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("Locked description"));
    expect(screen.queryByPlaceholderText("Describe this storyboard...")).not.toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByTitle("Unlock storyboard"));
      await settle();
    });

    expect(mockInvoke).toHaveBeenCalledWith("set_storyboard_lock", expect.objectContaining({
      relativePath: "demo.sb",
      locked: false,
    }));
  });

  it("toggles a section by clicking its title", () => {
    const section: StoryboardItem = {
      type: "section",
      title: "Build",
      description: "Original section framing",
      sketches: ["prototype.sk"],
    };
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, [section]),
      sketches: [sketchSummary("Prototype", "prototype.sk")],
    });

    render(<StoryboardView />);

    expect(screen.getByText("Loading sketch…")).toBeInTheDocument();
    act(() => {
      fireEvent.click(screen.getByRole("button", { name: "Build" }));
    });
    expect(screen.queryByText("Loading sketch…")).not.toBeInTheDocument();
  });

  it("toggles a sketch by clicking its title", async () => {
    const items: StoryboardItem[] = [{ type: "sketch_ref", path: "intro.sk" }];
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, items),
      sketches: [sketchSummary("Intro", "intro.sk")],
    });

    render(<StoryboardView />);

    expect(screen.getByText("Loading sketch…")).toBeInTheDocument();
    act(() => {
      fireEvent.click(screen.getByRole("button", { name: "Intro" }));
    });
    expect(screen.queryByText("Loading sketch…")).not.toBeInTheDocument();
  });

  it("edits section titles from the pencil without saving the description", async () => {
    const section: StoryboardItem = {
      type: "section",
      title: "Build",
      description: "Original section framing",
      sketches: [],
    };
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, [section]),
    });

    render(<StoryboardView />);

    fireEvent.click(screen.getByLabelText("Edit section title: Build"));
    const title = screen.getByDisplayValue("Build");
    fireEvent.change(title, {
      target: { value: "Build chapter" },
    });
    await act(async () => {
      fireEvent.blur(title);
      await settle();
    });

    expect(mockInvoke).toHaveBeenCalledWith("reorder_storyboard_items", expect.objectContaining({
      storyboardPath: "demo.sb",
      items: [expect.objectContaining({
        type: "section",
        title: "Build chapter",
        description: "Original section framing",
      })],
    }));
  });

  it("renders section descriptions as read-only markdown until edited", async () => {
    const section: StoryboardItem = {
      type: "section",
      title: "Build",
      description: "Original **section** framing",
      sketches: [],
    };
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, [section]),
    });

    render(<StoryboardView />);

    expect(screen.queryByDisplayValue("Original **section** framing")).not.toBeInTheDocument();
    expect(screen.getByText("section")).toBeInTheDocument();

    fireEvent.click(screen.getByText("section"));
    const description = screen.getByDisplayValue("Original **section** framing");
    fireEvent.change(description, {
      target: { value: "Updated section framing" },
    });
    await act(async () => {
      fireEvent.blur(description);
      await settle();
    });

    expect(mockInvoke).toHaveBeenCalledWith("reorder_storyboard_items", expect.objectContaining({
      storyboardPath: "demo.sb",
      items: [expect.objectContaining({
        type: "section",
        title: "Build",
        description: "Updated section framing",
      })],
    }));
  });

  it("removes a storyboard section", async () => {
    const items: StoryboardItem[] = [
      { type: "sketch_ref", path: "intro.sk" },
      {
        type: "section",
        title: "Build",
        description: "Original section framing",
        sketches: ["prototype.sk", "deploy.sk"],
      },
    ];
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, items),
    });

    render(<StoryboardView />);

    fireEvent.click(screen.getByTitle("Remove section"));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText("Remove section?")).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(within(dialog).getByText("Remove"));
      await settle();
    });

    expect(mockInvoke).toHaveBeenCalledWith("reorder_storyboard_items", expect.objectContaining({
      storyboardPath: "demo.sb",
      items: [{ type: "sketch_ref", path: "intro.sk" }],
    }));
  });

  it("keeps empty sections manageable in screen view", async () => {
    const section: StoryboardItem = {
      type: "section",
      title: "Build",
      description: "Original section framing",
      sketches: [],
    };
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, [section]),
    });

    render(<StoryboardView />);

    fireEvent.click(screen.getByRole("button", { name: "Screen" }));

    expect(screen.getByText("Build")).toBeInTheDocument();
    expect(screen.getByText("No sketches in this section yet.")).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByTitle("Remove section"));
      await settle();
    });

    expect(screen.getByRole("dialog")).toHaveTextContent("Remove section?");
  });

  it("renders screen view as read-only contained sketches", async () => {
    const items: StoryboardItem[] = [{ type: "sketch_ref", path: "intro.sk" }];
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, items),
      sketches: [sketchSummary("Intro", "intro.sk", 1)],
    });
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_sketch") return Promise.resolve(fullSketch("Intro"));
      if (command === "update_storyboard") return Promise.resolve();
      if (command === "get_storyboard") return Promise.resolve(activeStoryboard("Updated description"));
      if (command === "set_storyboard_lock") return Promise.resolve(activeStoryboard("Original description", true));
      if (command === "list_storyboards") return Promise.resolve([]);
      return Promise.resolve([]);
    });

    render(<StoryboardView />);

    fireEvent.click(screen.getByRole("button", { name: "Screen" }));
    await act(async () => {
      await settle();
      await settle();
    });

    expect(screen.getByRole("button", { name: "Collapse Intro" })).toBeInTheDocument();
    expect(screen.getByText("Contained narrative")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add Row" })).not.toBeInTheDocument();
  });

  it("keeps visual storyboard modes focused on contained items", () => {
    const items: StoryboardItem[] = [
      { type: "sketch_ref", path: "intro.sk" },
      {
        type: "section",
        title: "Build",
        description: "Original section framing",
        sketches: ["prototype.sk"],
      },
    ];
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, items),
      sketches: [
        sketchSummary("Intro", "intro.sk", 1),
        sketchSummary("Prototype", "prototype.sk", 1),
      ],
    });

    render(<StoryboardView />);

    fireEvent.click(screen.getByRole("button", { name: "Balanced" }));

    expect(screen.queryByRole("button", { name: "New Sketch" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Existing Sketch" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Section" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("Drag to reorder sketch")).toBeInTheDocument();
    expect(screen.getByLabelText("Drag to reorder section")).toBeInTheDocument();
  });

  it("waits for editor saves before review and blocks export on the named row", async () => {
    const items: StoryboardItem[] = [{ type: "sketch_ref", path: "intro.sk" }];
    useAppStore.setState({
      currentProject: { root: "demo", repo_root: "demo", name: "Demo" },
      activeStoryboard: activeStoryboard("Demo", false, items),
      sketches: [sketchSummary("Intro", "intro.sk", 1)],
    });
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "get_sketch") return fullSketch("Intro");
      if (command === "inspect_storyboard_video") {
        return {
          title: "Demo", revision: "checked", sketches: [], warnings: [],
          issues: ["Intro (intro.sk), row 1: Add a screenshot or an Elucim visual."],
        } satisfies ReviewPreflight;
      }
      return [];
    });
    let finishSave!: () => void;
    const pending = new Promise<void>((resolve) => { finishSave = resolve; });
    const unregister = registerEditorFlush(() => pending);
    try {
      render(<StoryboardView />);
      fireEvent.click(screen.getByRole("button", { name: "Export actions" }));
      await act(async () => {
        fireEvent.click(screen.getByRole("menuitem", { name: "Export review video" }));
        await settle();
      });
      expect(mockInvoke).not.toHaveBeenCalledWith("inspect_storyboard_video", expect.anything());
      await act(async () => {
        finishSave();
        await vi.advanceTimersByTimeAsync(0);
      });
      const dialog = within(screen.getByRole("dialog", { name: "Export review video" }));
      expect(dialog.getByRole("alert")).toHaveTextContent("Intro (intro.sk), row 1: Add a screenshot");
      expect(dialog.queryByRole("button", { name: /Save MP4/ })).not.toBeInTheDocument();
    } finally {
      unregister();
    }
  });

  it("cancels a review job that starts after its storyboard closes", async () => {
    useAppStore.setState({
      currentProject: { root: "demo", repo_root: "demo", name: "Demo" },
      activeStoryboard: activeStoryboard("Demo", false, [{ type: "sketch_ref", path: "intro.sk" }]),
    });
    vi.spyOn(exportIpc, "inspectStoryboardVideo").mockResolvedValue({
      title: "Demo", revision: "checked", issues: [], warnings: [],
      sketches: [{ title: "Intro", path: "intro.sk", section: null, rowCount: 1, durationSeconds: 2, visualRows: 0, narratedRows: 0 }],
    });
    vi.spyOn(dialogs, "save").mockResolvedValue("review.mp4");
    let start!: () => void;
    const registered = new Promise<void>((resolve) => { start = resolve; });
    const renderVideo = vi.spyOn(exportIpc, "exportStoryboardVideo").mockImplementation(async (_, progress) => {
      await registered;
      progress({ phase: "preparing", current: 0, total: 1, message: "Checking media" });
      return null;
    });
    const cancel = vi.spyOn(exportIpc, "cancelStoryboardVideo").mockResolvedValue(true);
    const onClose = vi.fn();
    try {
      const view = render(<StoryboardVideoExport path="demo.sb" projectRoot="demo" onClose={onClose} />);
      await act(() => vi.advanceTimersByTimeAsync(0));
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: /Save MP4/ }));
        await vi.advanceTimersByTimeAsync(0);
      });
      const [{ jobId }] = renderVideo.mock.calls[0];
      view.unmount();
      expect(cancel).not.toHaveBeenCalled();
      start();
      await renderVideo.mock.results[0].value;
      expect(cancel).toHaveBeenCalledExactlyOnceWith(jobId);
      expect(onClose).not.toHaveBeenCalled();
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("offers AI improvement for section descriptions", async () => {
    const section: StoryboardItem = {
      type: "section",
      title: "Build",
      description: "Original section framing",
      sketches: [],
    };
    useAppStore.setState({
      activeStoryboard: activeStoryboard("Original description", false, [section]),
    });

    render(<StoryboardView />);

    await act(async () => {
      fireEvent.click(screen.getByTitle("Improve section description with AI"));
      await settle();
    });

    expect(mockRunBackgroundAgentAction).toHaveBeenCalledWith(
      expect.stringContaining('Improve the description for section "Build" at index 0'),
      { label: "Improve section description" },
    );
  });
});
