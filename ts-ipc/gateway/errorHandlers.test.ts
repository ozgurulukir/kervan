import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { installGatewayErrorHandlers } from "./errorHandlers.js";
import { createLogger } from "../logger.js";

describe("installGatewayErrorHandlers", () => {
  test("registers stay-up handlers for both event types", () => {
    const installed: Array<[string, (...args: unknown[]) => unknown]> = [];
    const originalOn = process.on.bind(process);
    const originalCount = process.listenerCount.bind(process);
    process.on = ((event: string, handler: (...args: unknown[]) => unknown) => {
      installed.push([event, handler]);
      return process;
    }) as typeof process.on;
    process.listenerCount = () => 0;
    try {
      installGatewayErrorHandlers(createLogger("test-gw"));
      assert.deepEqual(
        installed.map(([event]) => event),
        ["uncaughtException", "unhandledRejection"],
      );
    } finally {
      process.on = originalOn;
      process.listenerCount = originalCount;
    }
  });

  test("is a no-op when handlers already exist", () => {
    const originalOn = process.on.bind(process);
    const originalCount = process.listenerCount.bind(process);
    let onCalls = 0;
    process.on = (() => {
      onCalls++;
      return process;
    }) as typeof process.on;
    process.listenerCount = () => 1;
    try {
      installGatewayErrorHandlers(createLogger("test-gw"));
      assert.equal(onCalls, 0);
    } finally {
      process.on = originalOn;
      process.listenerCount = originalCount;
    }
  });

  test("installed handlers log and do not exit", () => {
    const lines: string[] = [];
    const originalError = console.error;
    const originalOn = process.on.bind(process);
    const originalCount = process.listenerCount.bind(process);
    console.error = (line?: unknown) => {
      lines.push(String(line));
    };
    const handlers: Array<[(...args: unknown[]) => unknown]> = [];
    process.on = ((event: string, handler: never) => {
      handlers.push(handler as (...args: unknown[]) => unknown);
      return process;
    }) as typeof process.on;
    process.listenerCount = () => 0;
    try {
      installGatewayErrorHandlers(createLogger("test-gw"));
      const [onException, onRejection] = handlers;
      onException(new Error("boom"));
      onRejection("string reason");
      const joined = lines.join("\n");
      assert.match(joined, /Uncaught exception \(gateway staying up\): boom/);
      assert.match(joined, /Unhandled rejection.*string reason/);
    } finally {
      console.error = originalError;
      process.on = originalOn;
      process.listenerCount = originalCount;
    }
  });
});
