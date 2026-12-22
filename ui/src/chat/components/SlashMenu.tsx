import { For, Show } from "solid-js";
import { IconLock } from "../../components/Icons";
import { slashOptionId } from "../slashMenu";
import type { SlashCommand } from "../slashCommands";

export interface SlashMenuProps {
  items: readonly SlashCommand[];
  activeIndex: number;
  open: boolean;
  onPick: (command: SlashCommand) => void;
}

export function SlashMenu(props: SlashMenuProps) {
  return (
    <div
      id="slash-menu"
      class="slash-menu"
      classList={{ hidden: !props.open }}
      role="listbox"
      aria-label="Slash commands"
    >
      <For each={props.items}>
        {(command, index) => (
          <div
            id={slashOptionId(command)}
            class="slash-option"
            classList={{ active: index() === props.activeIndex }}
            role="option"
            aria-selected={index() === props.activeIndex}
            onPointerDown={(event) => {
              event.preventDefault();
              props.onPick(command);
            }}
          >
            <span class="slash-option-name">{command.name}</span>
            <span class="slash-option-desc">
              {command.usage ? command.usage : command.description}
            </span>
            <Show when={command.privileged}>
              <span class="slash-option-lock" aria-hidden="true">
                <IconLock size={12} />
              </span>
              <span class="slash-option-privileged">(privileged)</span>
            </Show>
          </div>
        )}
      </For>
    </div>
  );
}
