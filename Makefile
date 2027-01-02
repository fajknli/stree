PREFIX ?= $(HOME)/.local/bin
BINARY := stree

install:
	cargo build --release
	[ -f $(PREFIX)/$(BINARY) ] && cp -f $(PREFIX)/$(BINARY) $(PREFIX)/$(BINARY).bk || true
	install -m 755 target/release/$(BINARY) $(PREFIX)/$(BINARY)
	echo "installed -> $(PREFIX)/$(BINARY)"

revert:
	install -m 755 $(PREFIX)/$(BINARY).bk $(PREFIX)/$(BINARY)
	echo "reverted"

.PHONY: install revert
