/**
 * Collapsible new-workspace form (#1239): stays tucked behind a clean
 * "+ Add workspace" trigger so the sidebar remains calm until needed.
 */
import { Show, createSignal } from "solid-js";
import { IconPlus } from "../components/Icons";
import {
  NEW_WORKSPACE_PATH_ERROR,
  NOT_CONNECTED_ERROR,
  newWorkspaceCommand,
} from "./projects";

export function ProjectNewWorkspace(props: {
  onSubmitPrompt: (command: string) => boolean | void;
}) {
  const [expanded, setExpanded] = createSignal(false);
  const [path, setPath] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [scope, setScope] = createSignal("read-only");
  const [error, setError] = createSignal("");

  const add = (): void => {
    const command = newWorkspaceCommand({
      path: path(),
      description: description(),
      scope: scope(),
    });
    if (!command) {
      setError(NEW_WORKSPACE_PATH_ERROR);
      return;
    }
    if (props.onSubmitPrompt(command) === false) {
      setError(NOT_CONNECTED_ERROR);
      return;
    }
    setPath("");
    setDescription("");
    setError("");
    setExpanded(false);
  };

  return (
    <div class="project-new-wrap">
      <button
        type="button"
        class="project-new-toggle"
        aria-expanded={expanded()}
        onClick={() => setExpanded((v) => !v)}
      >
        <IconPlus size={13} />
        <span>{expanded() ? "Cancel" : "Add workspace"}</span>
      </button>
      <Show when={expanded()}>
        <div class="project-new">
          <input
            type="text"
            class="project-new-path"
            placeholder="/path/to/workspace"
            aria-label="New workspace path"
            value={path()}
            onInput={(event) => setPath(event.currentTarget.value)}
          />
          <input
            type="text"
            class="project-new-desc"
            placeholder="Description (optional)"
            aria-label="New workspace description"
            value={description()}
            onInput={(event) => setDescription(event.currentTarget.value)}
          />
          <select
            class="project-new-scope"
            aria-label="Workspace trust scope"
            value={scope()}
            onChange={(event) => setScope(event.currentTarget.value)}
          >
            <option value="read-only">Trust: read-only (default)</option>
            <option value="full">Trust: full</option>
          </select>
          <button type="button" class="project-new-add" onClick={add}>
            Add workspace
          </button>
          <Show when={error()}>
            <div class="project-new-error" role="status">
              {error()}
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
}
