/**
 * New-workspace form (#1239, successor of `mountNewWorkspace` in
 * `projectsPanel.js` #868): path + optional description + trust
 * scope, submitted through the slash bridge as one ordered
 * `/projects new … --trust --scope …` command.
 */
import { Show, createSignal } from "solid-js";
import {
  NEW_WORKSPACE_PATH_ERROR,
  NOT_CONNECTED_ERROR,
  newWorkspaceCommand,
} from "./projects";

export function ProjectNewWorkspace(props: {
  onSubmitPrompt: (command: string) => boolean | void;
}) {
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
  };

  return (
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
  );
}
