export CARGO_BUILD_JOBS ?= 4

.PHONY: build check release-check web-deps browser screenshots postgres

build:
	cargo build --locked --release

web-deps:
	npm --prefix web ci --include=dev --ignore-scripts --no-audit --no-fund --prefer-offline

check: web-deps
	cargo fmt --all -- --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked
	npm --prefix web run check
	npm --prefix web run lint
	npm --prefix web test

browser: web-deps
	cargo build --locked
	npm --prefix web run test:browser

screenshots: web-deps
	npm --prefix web run screenshots

postgres:
	cargo build --locked
	tests/postgres.sh

release-check: check build
	tests/examples.sh
	SVCMON_BIN="$(CURDIR)/target/release/svcmon" npm --prefix web run test:browser
