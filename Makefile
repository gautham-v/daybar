.PHONY: run install test check bundle clean

# Build the bundle and launch it (kills any running copy first).
TARGET_DIR := $(shell cargo metadata --no-deps --format-version 1 | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')

run: bundle
	@pkill -x daybar 2>/dev/null || true
	open "$(TARGET_DIR)/Daybar.app"

# Put the app somewhere permanent and run it from there. Launch-at-login
# registers whatever path the app was launched from, so a copy that lives in
# /Applications is the one worth registering.
install: bundle
	@pkill -x daybar 2>/dev/null || true
	rm -rf "/Applications/Daybar.app"
	cp -R "$(TARGET_DIR)/Daybar.app" "/Applications/Daybar.app"
	open "/Applications/Daybar.app"

# gpui compiles its Metal shaders with Xcode's `metal` tool. Without Xcode
# (Command Line Tools only), compile them at launch instead.
FEATURES := $(shell xcrun -f metal >/dev/null 2>&1 || echo --features runtime_shaders)

test:
	cargo test $(FEATURES)

check:
	cargo fmt --check
	cargo clippy $(FEATURES) --all-targets -- -D warnings

bundle:
	./scripts/bundle.sh

clean:
	cargo clean
