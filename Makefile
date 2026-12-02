PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
BINARY := retro-uninstaller

.PHONY: all build debug install uninstall test lint fmt check clean

all: build

build:
	cargo build --release --locked 2>/dev/null || cargo build --release

debug:
	cargo build

install: build
	install -Dm755 target/release/$(BINARY) "$(DESTDIR)$(BINDIR)/$(BINARY)"

uninstall:
	rm -f "$(DESTDIR)$(BINDIR)/$(BINARY)"

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt

check:
	cargo check --all-targets

clean:
	cargo clean
