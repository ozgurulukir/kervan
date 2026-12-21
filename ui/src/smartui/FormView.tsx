/**
 * Level-2 form (#1238). Controlled fields (text / select / checkbox)
 * round-trip a structured action payload over Transport with a
 * correlated ack folded into inline feedback (pending → success /
 * error; deadline timeout when no ack arrives). The ack listener and
 * the deadline timer are released in `onCleanup` — an unmounted form
 * keeps neither. Without a transport the submit fails immediately
 * ("not connected") instead of hanging to the deadline.
 */
import {
  For,
  Show,
  createSignal,
  onCleanup,
  onMount,
  useContext,
} from "solid-js";
import { SmartUIContext } from "./context";
import { arr, field, recItems, str } from "./fields";
import {
  FORM_ACK_TIMEOUT_MS,
  formFeedbackNext,
  formSubmitPayload,
  type FormFeedbackState,
} from "./form";
import type { SpecNode } from "./types";

let formSeq = 0;

interface FieldDef {
  name: string;
  label: string;
  type: string;
  options: Array<{ value: string; label: string }>;
  placeholder: string;
}

function fieldDefs(node: SpecNode): FieldDef[] {
  return recItems(node, "fields").map((fd, i) => ({
    name: str(fd.name ?? "field" + i),
    label: str(fd.label ?? fd.name ?? "field" + i),
    type: str(fd.type),
    placeholder: str(fd.placeholder),
    options: arr(fd.options).map((o) => {
      const rec =
        o && typeof o === "object" && !Array.isArray(o)
          ? (o as Record<string, unknown>)
          : null;
      return {
        value: rec ? str(rec.value) : str(o),
        label: rec ? str(rec.label) : str(o),
      };
    }),
  }));
}

function initialValues(
  node: SpecNode,
  defs: FieldDef[],
): Record<string, unknown> {
  const raw = recItems(node, "fields");
  const values: Record<string, unknown> = {};
  defs.forEach((def, i) => {
    const fd = raw[i] ?? {};
    values[def.name] =
      def.type === "checkbox" ? Boolean(fd.value) : str(fd.value);
  });
  return values;
}

export function Form(props: { node: SpecNode }) {
  const ctx = useContext(SmartUIContext);
  const defs = fieldDefs(props.node);
  const [values, setValues] = createSignal(initialValues(props.node, defs));
  const [feedback, setFeedback] = createSignal<FormFeedbackState | null>(null);
  let fbTimer: unknown = null;

  const fold = (msg: unknown): void => {
    setFeedback((prev) => formFeedbackNext(prev, msg, Date.now()));
  };

  let offFrame: (() => void) | undefined;
  onMount(() => {
    offFrame = ctx.transport?.onFrame((frame) => {
      if (frame.type === "formAck") fold(frame);
    });
  });
  onCleanup(() => {
    offFrame?.();
    if (fbTimer != null) clearTimeout(fbTimer as ReturnType<typeof setTimeout>);
  });

  const submit = (): void => {
    const current = { ...values() };
    const id = "f" + ++formSeq;
    const payload = formSubmitPayload(props.node, current, id);
    const pending: FormFeedbackState = {
      id,
      phase: "pending",
      message: "",
      deadline: Date.now() + FORM_ACK_TIMEOUT_MS,
    };
    setFeedback(pending);
    if (fbTimer != null) clearTimeout(fbTimer as ReturnType<typeof setTimeout>);
    fbTimer = setTimeout(() => fold(null), FORM_ACK_TIMEOUT_MS);
    if (!ctx.transport) {
      fold({ id, ok: false, message: "not connected" });
      return;
    }
    try {
      ctx.transport.send(
        JSON.stringify({
          action: "form",
          id,
          form: {
            form: payload.form,
            action: payload.action,
            values: payload.values,
          },
        }),
      );
    } catch {
      fold({ id, ok: false, message: "not connected" });
    }
  };

  const setField = (name: string, value: unknown): void => {
    setValues((prev) => ({ ...prev, [name]: value }));
  };

  return (
    <div class="sui-form">
      <Show when={field(props.node, "title")}>
        <div class="sui-card-title">{str(field(props.node, "title"))}</div>
      </Show>
      <For each={defs}>
        {(def) => (
          <label class="sui-field">
            <span class="sui-field-label">{def.label}</span>
            <Show
              when={def.type === "select"}
              fallback={
                def.type === "checkbox" ? (
                  <input
                    type="checkbox"
                    class="sui-check"
                    checked={Boolean(values()[def.name])}
                    onChange={(e) =>
                      setField(def.name, e.currentTarget.checked)
                    }
                  />
                ) : (
                  <input
                    type="text"
                    class="sui-input"
                    placeholder={def.placeholder || undefined}
                    value={str(values()[def.name])}
                    onInput={(e) => setField(def.name, e.currentTarget.value)}
                  />
                )
              }
            >
              <select
                class="sui-input"
                onChange={(e) => setField(def.name, e.currentTarget.value)}
              >
                <For each={def.options}>
                  {(o) => (
                    <option
                      value={o.value}
                      selected={str(values()[def.name]) === o.value}
                    >
                      {o.label}
                    </option>
                  )}
                </For>
              </select>
            </Show>
          </label>
        )}
      </For>
      <button type="button" class="sui-btn sui-form-submit" onClick={submit}>
        {str(field(props.node, "submit") ?? "") || "Submit"}
      </button>
      <div class="sui-form-feedback">
        <Show when={feedback()}>
          {(fb) => (
            <Show
              when={fb().phase === "pending"}
              fallback={
                fb().phase === "success" ? (
                  <span class="sui-badge sui-tone-ok">
                    {"✓ " + fb().message}
                  </span>
                ) : (
                  <span class="sui-badge sui-tone-error">
                    {"✕ " + fb().message}
                  </span>
                )
              }
            >
              <span class="sui-badge sui-tone-info">sending…</span>
            </Show>
          )}
        </Show>
      </div>
    </div>
  );
}
