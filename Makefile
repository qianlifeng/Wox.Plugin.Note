.PHONY: help test build package clean

WASM_TARGET := wasm32-wasip1
WASM_OUT := target/$(WASM_TARGET)/release/wox_plugin_note.wasm
DIST_DIR := dist
PACKAGE := wox.plugin.note.wox
POWERSHELL := powershell -NoProfile -ExecutionPolicy Bypass -Command

help:
	@echo "Available commands:"
	@echo "  make test     - Run Rust unit tests"
	@echo "  make build    - Build WASM plugin into $(DIST_DIR)"
	@echo "  make package  - Build and package $(PACKAGE)"
	@echo "  make clean    - Clean build artifacts"

test:
	cargo test

build:
	cargo build --target $(WASM_TARGET) --release
ifeq ($(OS),Windows_NT)
	$(POWERSHELL) "Copy-Item '$(WASM_OUT)' -Destination 'plugin.wasm' -Force"
	$(POWERSHELL) "if (Test-Path '$(DIST_DIR)') { Remove-Item -Recurse -Force '$(DIST_DIR)' }"
	$(POWERSHELL) "New-Item -ItemType Directory -Force -Path '$(DIST_DIR)\images' | Out-Null"
	$(POWERSHELL) "Copy-Item 'plugin.wasm' -Destination '$(DIST_DIR)\plugin.wasm'"
	$(POWERSHELL) "Copy-Item 'plugin.json' -Destination '$(DIST_DIR)\plugin.json'"
	$(POWERSHELL) "Copy-Item 'images\app.svg' -Destination '$(DIST_DIR)\images\app.svg'"
else
	cp $(WASM_OUT) plugin.wasm
	rm -rf $(DIST_DIR)
	mkdir -p $(DIST_DIR)/images
	cp plugin.wasm $(DIST_DIR)/plugin.wasm
	cp plugin.json $(DIST_DIR)/plugin.json
	cp images/app.svg $(DIST_DIR)/images/app.svg
endif

package: build
ifeq ($(OS),Windows_NT)
	$(POWERSHELL) "if (Test-Path 'wox.plugin.note.zip') { Remove-Item -Force 'wox.plugin.note.zip' }; if (Test-Path '$(PACKAGE)') { Remove-Item -Force '$(PACKAGE)' }; Compress-Archive -Path '$(DIST_DIR)\*' -DestinationPath 'wox.plugin.note.zip'; Move-Item 'wox.plugin.note.zip' '$(PACKAGE)'"
	$(POWERSHELL) "if (Test-Path '$(DIST_DIR)') { Remove-Item -Recurse -Force '$(DIST_DIR)' }"
else
	rm -f $(PACKAGE)
	cd $(DIST_DIR) && zip -r ../$(PACKAGE) .
	rm -rf $(DIST_DIR)
endif

clean:
ifeq ($(OS),Windows_NT)
	$(POWERSHELL) "foreach ($$path in @('$(DIST_DIR)', 'target', 'plugin.wasm', '$(PACKAGE)')) { if (Test-Path $$path) { Remove-Item -Recurse -Force $$path } }"
else
	rm -rf $(DIST_DIR) target plugin.wasm $(PACKAGE)
endif
