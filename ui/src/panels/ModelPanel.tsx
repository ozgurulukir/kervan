/**
 * Model management panel (#1239 cutover, successor of the Model
 * section in legacy `app.js` §7.1).
 *
 * Presentational like the other list panels: the host routes the
 * `config.model` reply into `config` and sends `switchModel` through
 * `onSwitch`. Every field renders as a text node; the masked key is
 * shown exactly as the daemon masked it, never unmasked.
 */
import { For, Show, createMemo, createSignal } from "solid-js";
import { asArray, asRecord, displayOf, numOf, textOf } from "./model";

export interface ModelFallback {
  model: string;
  apiType: string;
}

export interface ModelConfigModel {
  primary: string;
  apiType: string;
  baseUrl: string;
  keyMasked: string;
  contextWindow: number;
  thresholdRatio: number;
  fallbacks: ModelFallback[];
}

export interface ModelOption {
  value: string;
  label: string;
}

export const CUSTOM_MODEL = "__custom__";

export function modelConfigOf(data: unknown): ModelConfigModel {
  const record = asRecord(data) ?? {};
  const fallbacks: ModelFallback[] = [];
  for (const entry of asArray(record.fallback_chain)) {
    const row = asRecord(entry);
    const model = textOf(row?.model);
    if (model) fallbacks.push({ model, apiType: textOf(row?.api_type) });
  }
  return {
    primary: textOf(record.primary_model),
    apiType: textOf(record.primary_api_type),
    baseUrl: textOf(record.primary_base_url),
    keyMasked: textOf(record.primary_api_key_masked),
    contextWindow: numOf(record.primary_context_window),
    thresholdRatio: numOf(record.primary_threshold_ratio, 0.7),
    fallbacks,
  };
}

/** Primary (starred), then deduped fallbacks, then the custom entry. */
export function modelOptionsOf(config: ModelConfigModel): ModelOption[] {
  const options: ModelOption[] = [];
  const seen = new Set<string>();
  const push = (value: string, label: string): void => {
    if (!value || seen.has(value)) return;
    seen.add(value);
    options.push({ value, label });
  };
  if (config.primary) {
    push(config.primary, "\u2605 " + config.primary + " (primary)");
  }
  for (const fallback of config.fallbacks) {
    push(
      fallback.model,
      fallback.model + (fallback.apiType ? " (" + fallback.apiType + ")" : ""),
    );
  }
  options.push({
    value: CUSTOM_MODEL,
    label: "\u270F\uFE0F Custom model\u2026",
  });
  return options;
}

export interface ModelPanelProps {
  config: unknown;
  currentModel?: string;
  result?: string;
  onSwitch?: (model: string) => void;
}

export function ModelPanel(props: ModelPanelProps) {
  const config = createMemo(() => modelConfigOf(props.config));
  const options = createMemo(() => modelOptionsOf(config()));
  const [picked, setPicked] = createSignal("");
  const [custom, setCustom] = createSignal("");
  // Legacy preselect: the active tab's model when offered, else primary.
  const preferred = createMemo(() => {
    const current = props.currentModel;
    if (current && options().some((option) => option.value === current)) {
      return current;
    }
    return config().primary || CUSTOM_MODEL;
  });
  const selected = createMemo(() => picked() || preferred());
  const isCustom = createMemo(() => selected() === CUSTOM_MODEL);

  const switchModel = (): void => {
    const value = isCustom() ? custom().trim() : selected();
    if (value) props.onSwitch?.(value);
  };

  return (
    <div class="model-panel">
      <div class="model-current">
        <b>Current Model:</b> <span>{props.currentModel || "(unknown)"}</span>
      </div>
      <Show
        when={config().primary}
        fallback={<div class="panel-empty">Loading model config…</div>}
      >
        <div class="model-primary">
          <span>{"\u{1F4E6} " + config().primary}</span>{" "}
          <span class="panel-item-id">
            {"(" + (config().apiType || "?") + ")"}
          </span>
        </div>
        <Show when={config().contextWindow > 0}>
          <div class="panel-item-id">
            {"Context: " +
              displayOf(config().contextWindow) +
              " \u00B7 compact @ " +
              Math.round(config().thresholdRatio * 100) +
              "%"}
          </div>
        </Show>
        <Show when={config().baseUrl}>
          <div class="panel-item-id">{config().baseUrl}</div>
        </Show>
        <Show when={config().keyMasked}>
          <div class="panel-item-id">{"Key: " + config().keyMasked}</div>
        </Show>
      </Show>
      <div class="model-switch-row">
        <label>
          Switch to:{" "}
          <select
            aria-label="Model"
            value={selected()}
            onChange={(event) => setPicked(event.currentTarget.value)}
          >
            <For each={options()}>
              {(option) => <option value={option.value}>{option.label}</option>}
            </For>
          </select>
        </label>
      </div>
      <Show when={isCustom()}>
        <div class="model-custom-row">
          <input
            type="text"
            placeholder="custom model name"
            aria-label="Custom model name"
            value={custom()}
            onInput={(event) => setCustom(event.currentTarget.value)}
          />
        </div>
      </Show>
      <button type="button" class="btn-secondary" onClick={switchModel}>
        Switch Model
      </button>
      <Show when={props.result}>
        <div class="model-result">{props.result}</div>
      </Show>
    </div>
  );
}
