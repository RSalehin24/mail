PYTHON ?= .venv/bin/python

# Every Docker suite rebuilds and retags mail-admin:qualification; parallel runs replace each other's image.
.NOTPARALLEL:

.PHONY: rust-check rust-musl rust-api ui preview preview-code fixture-space wheels restic build lint typecheck unit integration maddy-integration runtime-integration linux-check browser check
fixture-space:
	$(PYTHON) tools/check_fixture_disk.py
restic:
	$(PYTHON) tools/fetch_restic.py linux_amd64
wheels:
	$(PYTHON) -m pip download --require-hashes --only-binary=:all: --platform manylinux_2_34_x86_64 --platform manylinux_2_28_x86_64 --platform manylinux_2_17_x86_64 --platform linux_x86_64 --python-version 3.15 --implementation cp --abi cp315 -r requirements-dev.lock --dest build/wheels
build: fixture-space wheels
	docker build --platform linux/amd64 --target runtime -t mail-admin:candidate .
lint:
	$(PYTHON) -m ruff check backend helper host shared tests tools
	cd frontend && npm run lint
typecheck:
	$(PYTHON) -m mypy
	cd frontend && npm run typecheck
unit:
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) tools/run_tests.py unit
integration:
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) tools/run_tests.py integration
maddy-integration: fixture-space wheels restic build
	docker build --platform linux/amd64 --target qualification -t mail-admin:qualification .
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) tools/run_linux.py
runtime-integration: build restic
	docker build --platform linux/amd64 --target qualification -t mail-admin:qualification .
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) tools/run_linux.py --suite runtime
linux-check: maddy-integration runtime-integration
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) tools/run_linux.py --suite unit
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) tools/run_linux.py --suite integration
# The UI in headless Chrome against the Rust router (the `ui_fixture` example: HTTPS, fake DNS,
# fake Brevo, seeded data), inside a namespace with no network (D-222).
browser: ui
	cd rust && cargo build --locked -p mailadmin-web --example ui_fixture
	sh tools/browser_sandbox.sh
# The old tests/integration API checks, ported black-box (7.14), against the Rust router (the
# `ui_fixture` example, one per test) over HTTPS in a namespace with no network; needs `make ui`.
rust-api:
	cd rust && cargo build --locked -p mailadmin-web --example ui_fixture
	PYTHON=$(PYTHON) sh tools/rust_api_sandbox.sh
reads:
	cd frontend && npm run test:reads
check: lint typecheck reads unit integration

# Rust application (docs/plan, stage R0): format, lints as errors, tests, supply-chain policy.
rust-check:
	cd rust && cargo fmt --all --check
	cd rust && cargo clippy --workspace --all-targets --locked -- -D warnings
	cd rust && cargo test --workspace --locked
	cd rust && cargo deny check
	cd rust && cargo audit --deny warnings
	sh rust/deploy/test-deploy.sh
	$(PYTHON) -m ruff check rust/harness
	PYTHONDONTWRITEBYTECODE=1 $(PYTHON) -m unittest discover -s rust/harness
# The web UI the Rust binary embeds: built, then each text file precompressed (served when the
# browser accepts gzip; -n keeps the output the same for the same input).
ui:
	npm --prefix frontend run build
	find frontend/dist -type f \( -name '*.js' -o -name '*.css' -o -name '*.html' -o -name '*.svg' -o -name '*.webmanifest' \) -exec gzip -9 -k -n -f {} +
# The dashboard with fake data in your own Chrome (D-225); `make preview-code` prints a sign-in code.
preview: ui
	cd rust && cargo build --locked -p mailadmin-web --example ui_fixture
	sh tools/preview.sh
preview-code:
	$(PYTHON) tools/preview_code.py
# Static musl release binary built in a pinned builder container (workstation only, never on the server).
# Needs `make ui` first; the UI is embedded.
rust-musl:
	sh rust/deploy/musl-build.sh
