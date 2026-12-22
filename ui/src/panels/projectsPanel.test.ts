// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { ProjectsPanel } from "./ProjectsPanel";
import type { ProjectEntry } from "./projects";

const cleanups: Array<() => void> = [];

afterEach(() => {
  while (cleanups.length) cleanups.pop()?.();
  document.body.innerHTML = "";
});

describe("ProjectsPanel", () => {
  it("moves the active highlight reactively when activeTab changes", () => {
    const projects: ProjectEntry[] = [
      { id: "p1", cwd: "/ws/rubik", description: "rubik" },
      { id: "p2", cwd: "/ws/renAI", description: "renAI" },
    ];
    const [activeTab, setActiveTab] = createSignal<string>("/ws/rubik");
    const container = document.createElement("div");
    document.body.append(container);
    const dispose = render(
      () =>
        createComponent(ProjectsPanel, {
          projects,
          get activeTab() {
            return activeTab();
          },
        }),
      container,
    );
    cleanups.push(() => {
      dispose();
      container.remove();
    });

    const activeCwds = () =>
      Array.from(container.querySelectorAll(".project-item.active")).map((el) =>
        el.getAttribute("data-cwd"),
      );

    expect(activeCwds()).toEqual(["/ws/rubik"]);

    setActiveTab("/ws/renAI");
    expect(activeCwds()).toEqual(["/ws/renAI"]);

    setActiveTab("__home__");
    expect(activeCwds()).toEqual(["__home__"]);
  });
});
