/**
 * SmartUI root renderer (#1238).
 *
 * Normalizes nested/flat specs, binds `spec.data` live datasets through
 * the Transport store (subscriptions released in `onCleanup`, which
 * sends `unwatch`), interpolates `{{ }}`/`{% %}`/`$ref` against the
 * live context, and dispatches each node to its SolidJS component.
 * Every dynamic string renders as a JSX text child — there is no
 * raw-HTML sink anywhere in this tree. Per-node errors degrade to an
 * inert placeholder (ErrorBoundary), unknown types likewise.
 */
import {
  ErrorBoundary,
  For,
  Show,
  createMemo,
  onCleanup,
  type JSX,
} from "solid-js";
import { createStore } from "solid-js/store";
import { Card, Metrics } from "./cards";
import { SmartUIContext, type SmartUIContextValue } from "./context";
import { Actions, Chart, Links, List, Status } from "./data";
import { Feed } from "./FeedView";
import { Form } from "./FormView";
import { childNodes } from "./primitives";
import { Alert, Heading, Kv, Progress, Text, Timeline } from "./primitives";
import { Table } from "./table";
import { Telemetry } from "./TelemetryView";
import { DatasetStore } from "./live";
import { specRootNodes } from "./normalize";
import { subst } from "./subst";
import type { Transport } from "../transport/types";
import type { DataDecls, SpecNode } from "./types";
import "./smartui.css";

export interface SmartUIProps {
  spec: unknown;
  transport?: Transport;
  store?: DatasetStore;
  onActionPrompt?: (prompt: string) => void;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return Boolean(v) && typeof v === "object" && !Array.isArray(v);
}

function dataDecls(spec: unknown): DataDecls {
  if (!isRecord(spec) || !isRecord(spec.data)) return {};
  return spec.data as DataDecls;
}

/** One spec node → its component (unknown/error → inert placeholder). */
export function SmartUINode(props: { node: SpecNode }): JSX.Element {
  const node = props.node;
  const type = typeof node.type === "string" ? node.type.toLowerCase() : "";
  const renderChildren = (): JSX.Element => (
    <For each={childNodes(node)}>
      {(child) =>
        isRecord(child) ? (
          <SmartUINode node={child as SpecNode} />
        ) : (
          <>{child == null ? "" : String(child)}</>
        )
      }
    </For>
  );
  const body = (): JSX.Element => {
    switch (type) {
      case "heading":
        return <Heading node={node} />;
      case "text":
        return <Text node={node} />;
      case "card":
        return <Card node={node}>{renderChildren()}</Card>;
      case "metrics":
        return <Metrics node={node} />;
      case "table":
        return <Table node={node} />;
      case "status":
        return <Status node={node} />;
      case "alert":
        return <Alert node={node} />;
      case "progress":
        return <Progress node={node} />;
      case "list":
        return <List node={node} />;
      case "links":
        return <Links node={node} />;
      case "actions":
        return <Actions node={node} />;
      case "kv":
        return <Kv node={node} />;
      case "timeline":
        return <Timeline node={node} />;
      case "chart":
        return <Chart node={node} />;
      case "form":
        return <Form node={node} />;
      case "activity-feed":
        return <Feed node={node} />;
      case "telemetry":
        return <Telemetry node={node} />;
      default:
        return (
          <div class="sui-unknown">
            {"unknown component: " + String(node.type)}
          </div>
        );
    }
  };
  return (
    <ErrorBoundary
      fallback={(err: unknown) => (
        <div class="sui-unknown">
          {"render error: " +
            String((err as { message?: unknown })?.message ?? err)}
        </div>
      )}
    >
      {body()}
    </ErrorBoundary>
  );
}

function NodeList(props: { nodes: SpecNode[] }) {
  return (
    <div class="sui-root">
      <For each={props.nodes}>{(n) => <SmartUINode node={n} />}</For>
    </div>
  );
}

function LiveNode(props: { node: SpecNode; values: Record<string, unknown> }) {
  // Isolate each root node's substitution memo so updating dataset A
  // never re-runs or remounts sibling nodes bound only to dataset B.
  const resolved = createMemo<SpecNode | null>(() => {
    const out = subst(props.node, props.values);
    return isRecord(out) ? (out as SpecNode) : null;
  });
  return (
    <Show when={resolved()} fallback={<>—</>} keyed>
      {(n) => <SmartUINode node={n} />}
    </Show>
  );
}

function LiveSmartUI(props: {
  spec: unknown;
  nodes: SpecNode[];
  store: DatasetStore;
}) {
  const decls = dataDecls(props.spec);
  const names = Object.keys(decls);
  const [values, setValues] = createStore<Record<string, unknown>>({});

  // Normalize undefined to null so Solid's store does not delete the key
  // and keep `loading()` stuck true when a gateway reply omits `body`.
  // Wholesale replacement (not reconcile): reconcile mutates in place and
  // preserves proxy identity, so memos subscribed only to a collection
  // property (e.g. `a.items`) never rerun when the array grows or an
  // item flips. Replacing the value notifies property subscribers;
  // sibling nodes bound to other datasets stay isolated.
  const applyDataset = (name: string, body: unknown): void => {
    setValues(name, body === undefined ? null : body);
  };

  const cleanups: Array<() => void> = [];
  for (const name of names) {
    const path = String(decls[name]?.path ?? "");
    cleanups.push(
      props.store.subscribe(path, (body) => {
        applyDataset(name, body);
      }),
    );
    props.store
      .request(path)
      .then((snap) => {
        applyDataset(name, snap.body);
      })
      .catch((err: unknown) => {
        applyDataset(name, {
          __error: String((err as { message?: unknown })?.message ?? err),
        });
      });
  }
  onCleanup(() => {
    for (const fn of cleanups) fn();
  });

  const loading = createMemo(() => names.some((n) => !(n in values)));

  return (
    <div class="sui-root sui-live">
      <Show
        when={!loading()}
        fallback={<div class="sui-shimmer">connecting live data…</div>}
      >
        <For each={props.nodes}>
          {(n) => <LiveNode node={n} values={values} />}
        </For>
      </Show>
    </div>
  );
}

export function SmartUI(props: SmartUIProps) {
  const ownedStore = createMemo<DatasetStore | undefined>(
    () =>
      props.store ??
      (props.transport ? new DatasetStore(props.transport) : undefined),
  );
  onCleanup(() => {
    if (!props.store) ownedStore()?.dispose();
  });

  const ctxValue = createMemo<SmartUIContextValue>(() => ({
    transport: props.transport,
    store: ownedStore(),
    onActionPrompt: props.onActionPrompt,
  }));

  const nodes = createMemo<SpecNode[] | null>(() => specRootNodes(props.spec));
  const decls = createMemo(() => dataDecls(props.spec));
  const isLive = createMemo(
    () => Boolean(ownedStore()) && Object.keys(decls()).length > 0,
  );

  return (
    <SmartUIContext.Provider value={ctxValue()}>
      <Show
        when={nodes()}
        fallback={<div class="sui-unknown">invalid smartui spec</div>}
      >
        {(list) =>
          isLive() && ownedStore() ? (
            <LiveSmartUI
              spec={props.spec}
              nodes={list()}
              store={ownedStore() as DatasetStore}
            />
          ) : (
            <NodeList nodes={list()} />
          )
        }
      </Show>
    </SmartUIContext.Provider>
  );
}

export default SmartUI;
