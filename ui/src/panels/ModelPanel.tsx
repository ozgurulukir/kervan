/**
 * Model management panel (#1239 cutover, successor of the Model
 * section in legacy `app.js` §7.1).
 */
import { For, Show, createMemo, createSignal } from "solid-js";
import { IconCheck } from "../components/Icons";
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

  const preferred = createMemo(() => {
    const current = props.currentModel;
    if (current && options().some((option) => option.value === current)) {
      return current;
    }
    return config().primary || CUSTOM_MODEL;
  });
  const selected = createMemo(() => picked() || preferred());
  const isCustom = createMemo(() => selected() === CUSTOM_MODEL);

  const selectAndSwitch = (value: string): void => {
    setPicked(value);
    if (value !== CUSTOM_MODEL) {
      props.onSwitch?.(value);
    }
  };

  const applyCustom = (): void => {
    const value = custom().trim();
    if (value) props.onSwitch?.(value);
  };

  return (
    <div class="model-panel">
      <div class="model-list" role="listbox" aria-label="Available models">
        <For each={options()}>
          {(option) => {
            const active = () => selected() === option.value;
            const isPrimary = () => option.value === config().primary;
            const cleanName = () =>
              option.value === CUSTOM_MODEL ? "Custom model…" : option.value;
            return (
              <button
                type="button"
                role="option"
                data-value={option.value}
                aria-selected={active()}
                class={"model-option-row" + (active() ? " active" : "")}
                onClick={() => selectAndSwitch(option.value)}
              >
                <span class="model-option-name">{cleanName()}</span>
                <Show when={isPrimary()}>
                  <span class="model-badge">Primary</span>
                </Show>
                <Show when={active()}>
                  <span class="model-check">
                    <IconCheck size={15} />
                  </span>
                </Show>
              </button>
            );
          }}
        </For>
      </div>

      <Show when={isCustom()}>
        <div class="model-custom-row">
          <input
            type="text"
            placeholder="Enter custom model id…"
            aria-label="Custom model name"
            value={custom()}
            onInput={(event) => setCustom(event.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                applyCustom();
              }
            }}
          />
          <button type="button" class="btn-primary" onClick={applyCustom}>
            Apply
          </button>
        </div>
      </Show>

      <Show when={props.result}>
        <div class="model-result">{props.result}</div>
      </Show>

      <Show
        when={config().primary}
        fallback={<div class="panel-empty">Loading model config…</div>}
      >
        <div class="model-meta-card">
          <div class="model-meta-row">
            <span>Current Model:</span>
            <span class="tabular">
              {props.currentModel || config().primary}
            </span>
          </div>
          <Show when={config().apiType}>
            <div class="model-meta-row">
              <span>API</span>
              <span>{config().apiType}</span>
            </div>
          </Show>
          <Show when={config().contextWindow > 0}>
            <div class="model-meta-row">
              <span>Context window</span>
              <span class="tabular">
                {displayOf(config().contextWindow) +
                  " · compact @ " +
                  Math.round(config().thresholdRatio * 100) +
                  "%"}
              </span>
            </div>
          </Show>
          <Show when={config().baseUrl}>
            <div class="model-meta-row">
              <span>Endpoint</span>
              <span class="model-meta-mono">{config().baseUrl}</span>
            </div>
          </Show>
          <Show when={config().keyMasked}>
            <div class="model-meta-row">
              <span>Key</span>
              <span class="model-meta-mono">{config().keyMasked}</span>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
}
