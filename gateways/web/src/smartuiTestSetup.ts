// Browser-global stubs so smartuiTelemetry.test.ts can statically import
// the classic-script IIFE public/smartui.js under node ("type": "module").
// ESM evaluates dependencies depth-first in declaration order, so importing
// this module BEFORE smartui.js guarantees the stub `window` exists when
// the IIFE registers its top-level listener and publishes window.SmartUI.
// Only pure helpers are exercised by the tests — no DOM is touched at load
// or by the exported helpers, so the stubs stay deliberately minimal.
interface StubWindow {
  SmartUI?: unknown;
  addEventListener: () => void;
  removeEventListener: () => void;
  dispatchEvent: () => boolean;
}

export const stubWindow: StubWindow = {
  addEventListener: () => {},
  removeEventListener: () => {},
  dispatchEvent: () => true,
};

// smartui.js references the bare identifier `window`; bare identifiers
// resolve against globalThis properties, so publish the stub there.
const globalScope = globalThis as unknown as {
  window?: StubWindow;
  document?: unknown;
};
globalScope.window ??= stubWindow;

// Bare `document` references inside smartui.js resolve against globalThis
// if any future load-time code touches it; the pure helpers under test
// never do.
if (!globalScope.document) {
  globalScope.document = {
    createElement: () => ({
      style: {},
      className: "",
      appendChild() {},
      addEventListener() {},
    }),
  };
}
