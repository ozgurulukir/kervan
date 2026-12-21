// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { createRetryControl } from "./reconnectControl";

function dom() {
  document.body.innerHTML =
    '<div id="status-bar"><span id="status-text" class="ok">Connected</span></div><div id="row"></div>';
  return {
    control: createRetryControl({ document, window }),
    status: document.getElementById("status-text") as HTMLElement,
    bar: document.getElementById("status-bar") as HTMLElement,
    row: document.getElementById("row") as HTMLElement,
  };
}

describe("retry control", () => {
  it("arms one control and replaces a previous binding on re-offer", () => {
    const { control, status, bar, row } = dom();
    let retries = 0;
    control.offer(() => retries++, "Refused", "/a", row);
    control.offer(() => retries++, "Refused", "/a", row);
    expect(bar.querySelectorAll(".status-retry")).toHaveLength(1);
    expect(row.querySelectorAll(".msg-retry")).toHaveLength(1);
    expect(status.textContent).toBe("Refused");
    expect(status.className).toBe("error");
    (bar.querySelector(".status-retry") as HTMLButtonElement).click();
    expect(retries).toBe(1);
    expect(bar.querySelectorAll(".status-retry")).toHaveLength(0);
    expect(row.querySelectorAll(".msg-retry")).toHaveLength(0);
    expect(status.textContent).toBe("Connected");
    expect(status.className).toBe("ok");
  });

  it("disarms only for the matching tab's connected event", () => {
    const { control, bar } = dom();
    control.offer(() => {}, "Refused", "/a");
    window.dispatchEvent(
      new CustomEvent("kervan:connected", { detail: { cwd: "/b" } }),
    );
    expect(bar.querySelectorAll(".status-retry")).toHaveLength(1);
    window.dispatchEvent(
      new CustomEvent("kervan:connected", { detail: { cwd: "/a" } }),
    );
    expect(bar.querySelectorAll(".status-retry")).toHaveLength(0);
  });

  it("release is idempotent and returns null without a status bar", () => {
    const { control, status } = dom();
    const disarm = control.offer(() => {}, "Auth failed", "/a");
    expect(disarm).toBeTypeOf("function");
    control.release();
    expect(status.textContent).toBe("Connected");
    control.release();
    document.body.innerHTML = "";
    expect(control.offer(() => {}, "Disconnected")).toBeNull();
  });
});
