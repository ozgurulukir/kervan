# Kervan Permission System

[Home](../../README.md) > [permissions](./README.md) > **Kervan Permission System**

This document describes Kervan's tool execution permission control mechanism, including architecture, data structures, checking flow, and configuration.

## Table of Contents

1. [Architecture Overview](architecture.md#1-architecture-overview)
2. [Core Data Structures](data-structures.md#2-core-data-structures)
3. [PermissionManager — Rule Matching Engine](rule-engine.md#3-permissionmanager--rule-matching-engine)
4. [PermissionGate — Async Decision Channel](gate.md#4-permissiongate--async-decision-channel)
5. [ToolExecutor — Execution Pipeline](executor.md#5-toolexecutor--execution-pipeline)
6. [Built-in Guards — Live Path Deny, Command, and Fetch Checks](guards.md#6-built-in-guards--live-path-deny-command-and-fetch-checks)
7. [Security Module — Dangerous Command Blocking](security-module.md#7-security-module--dangerous-command-blocking)
8. [Full Permission Check Flow](check-flow.md#8-full-permission-check-flow)
9. [Configuration](configuration-search-writes.md#9-configuration)
10. [Cross-Node Consent Gate — Mesh Inbound Executions](consent-gate.md#10-cross-node-consent-gate--mesh-inbound-executions)

---

Previous: [Bundled Skills](../configuration/bundled-skills.md) | [Index](./README.md) | Next: [Architecture Overview](architecture.md)
