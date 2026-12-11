# Local mirror of .github/workflows/ci.yml and changelog.yml. `make verify` is the gate.

CHANGIE := go run github.com/miniscruff/changie@v1.24.0
BASE_REF ?= origin/main

.PHONY: verify fmt fmt-check clippy test doc review-test release-test zizmor review-metrics changelog-check changelog-new release-check release-tag-check

verify: fmt-check clippy test doc review-test
	@echo "verify: OK"

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

clippy:
	cargo clippy --all-targets --all-features -- -D warnings

test:
	cargo test --all-targets
	cargo test --all-targets --all-features

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features

# Review/release tooling tests (Python 3.11+ stdlib and Git; no installs).
review-test:
	python3 -m unittest discover -s scripts/tests

# Integration checks: install scripts/release-tests dependencies and pinned Changie first.
release-test:
	npm --prefix scripts/release-tests test

zizmor:
	zizmor --persona pedantic .github/workflows/

review-metrics:
	GITHUB_REPOSITORY=backblaze-labs/b2-sdk-rust python3 scripts/review_metrics.py $(DAYS)

# A PR that changes library code (src/ outside tests, or Cargo.toml) must add a changelog fragment.
changelog-check:
	@git rev-parse --verify --quiet $(BASE_REF) > /dev/null || { echo "BASE_REF $(BASE_REF) not found; run 'git fetch origin' or pass BASE_REF=<ref>."; exit 1; }
	@if git diff --name-only $(BASE_REF)...HEAD -- src Cargo.toml ':!src/**/tests/**' ':!src/**/tests.rs' ':!src/*_tests.rs' ':!src/**/*_tests.rs' |  grep -q .; then \
		git diff --name-only --diff-filter=A $(BASE_REF)...HEAD -- '.changes/unreleased/*.yaml' '.changes/v*.md' | grep -q . \
		|| { echo "No changelog entry: run 'make changelog-new' (or label the PR skip-changelog)."; exit 1; }; \
	fi
	@if ls .changes/unreleased/*.yaml > /dev/null 2>&1; then $(CHANGIE) batch auto --dry-run > /dev/null; fi

changelog-new:
	$(CHANGIE) new

# Holds a release while solvable security or quality findings are open (see RELEASE.md).
release-check:
	scripts/release-check.sh

# Verify a release tag; run from a trusted main checkout; TAG must already exist locally.
release-tag-check:
	python3 scripts/release_tag.py "$(TAG)"
