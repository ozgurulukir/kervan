.PHONY: help install test check check-all check-web check-js run tui build clean

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | \
		awk 'BEGIN {FS = ":.*?## "}; {printf "\033[36m%-15s\033[0m %s\n", $$1, $$2}'

# ======== Install ========

install: ## Install all dependencies (Rust + Node.js)
	@echo "==> Installing Rust dependencies..."
	cd kervan-core && cargo fetch
	@echo "==> Installing Node.js workspace dependencies..."
	npm install
	@echo "==> Done. Run 'make run' to start."

build: ## Build release binaries (kervan-core & kervan-team)
	cd kervan-core && cargo build --release
	@echo "Binaries: kervan-core/target/release/{kervan-core, kervan-team}"

# ======== Quality ========

test: ## Run all Rust tests
	cd kervan-core && cargo test -- --test-threads=2

test-fast: ## Run unit tests only (skip slow integration tests)
	cd kervan-core && cargo test --lib -- --test-threads=4

check: ## Cargo check (fast compile verification)
	cd kervan-core && cargo check --all-targets --all-features

clippy: ## Run clippy lints
	cd kervan-core && cargo clippy --all-targets --all-features -- -D warnings

fmt: ## Run rustfmt check
	cd kervan-core && cargo fmt -- --check

fmt-fix: ## Auto-fix formatting
	cd kervan-core && cargo fmt

check-js: ## Type-check + syntax-check all kervan-web sources
	cd gateways/web && npm run check

check-web: check-js ## Alias for kervan-web checks

check-all: check clippy fmt check-web ## All quality checks (no tests)

# ======== Run ========

run: ## Start the Kervan daemon
	cd kervan-core && cargo run --bin kervan-core -- --daemon --cwd $(shell pwd)

tui: ## Start the TUI (requires daemon running)
	@SOCK=$$( { [ -n "$$XDG_RUNTIME_DIR" ] && find "$$XDG_RUNTIME_DIR" -maxdepth 1 -name "kervan*.sock" 2>/dev/null; find /tmp -name "kervan*.sock" -user "$$USER" 2>/dev/null; } | head -1 ); \
	if [ -z "$$SOCK" ]; then \
		echo "ERROR: No daemon socket found. Start daemon first: make run"; \
		exit 1; \
	fi; \
	echo "Connecting to $$SOCK"; \
	cd ts-ipc && npm run tui -- $$SOCK

cli: ## Run CLI (one-shot command, requires daemon)
	@SOCK=$$( { [ -n "$$XDG_RUNTIME_DIR" ] && find "$$XDG_RUNTIME_DIR" -maxdepth 1 -name "kervan*.sock" 2>/dev/null; find /tmp -name "kervan*.sock" -user "$$USER" 2>/dev/null; } | head -1 ); \
	if [ -z "$$SOCK" ]; then \
		echo "ERROR: No daemon socket found. Start daemon first: make run"; \
		exit 1; \
	fi; \
	cd ts-ipc && npx tsx cli.ts --socket $$SOCK

# ======== Cleanup ========

clean: ## Clean build artifacts
	cd kervan-core && cargo clean
	rm -rf node_modules
	@echo "Cleaned. Run 'make install' to restore."

# ======== Team ========

team-build: ## Build kervan-team CLI
	cd kervan-core && cargo build --release --bin kervan-team
	@echo "Built: kervan-core/target/release/kervan-team"

team-validate: ## Validate a DAG JSON file (usage: make team-validate DAG=my_workflow.json)
	cd kervan-core && cargo run --bin kervan-team -- validate $(DAG)

team-dot: ## Generate DOT graph from DAG (usage: make team-dot DAG=my_workflow.json)
	cd kervan-core && cargo run --bin kervan-team -- dot $(DAG)

team-run: ## Execute a DAG workflow (usage: make team-run DAG=my_workflow.json)
	cd kervan-core && cargo run --bin kervan-team -- run $(DAG)
