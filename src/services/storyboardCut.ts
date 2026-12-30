import { useAppStore } from "../stores/appStore";
import { currentWorkspaceGeneration } from "../stores/workspaceHelpers";
import { settleDocumentWrites } from "./documentSaves";

/** Both presentation and video must see the result of queued reorders and split-editor saves. */
export async function settledStoryboard(path: string, projectRoot: string) {
  const generation = currentWorkspaceGeneration();
  await settleDocumentWrites();
  const state = useAppStore.getState();
  if (generation !== currentWorkspaceGeneration() || state.movingProjectRoot
    || state.currentProject?.root !== projectRoot || state.activeStoryboardPath !== path || !state.activeStoryboard) {
    throw new Error("The open storyboard changed. Try again from the storyboard you want to use.");
  }
  return state.activeStoryboard;
}
