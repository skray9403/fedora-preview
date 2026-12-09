# fedora-preview

Minimal Rust + GTK4 / Libadwaita workspace replicating Apple Preview's dual-mode architecture on Fedora.

## Fedora Dependencies
```bash
sudo dnf install gtk4-devel libadwaita-devel poppler-glib-devel \
  gegl04-devel fontconfig-devel libseccomp-devel glycin-loaders bubblewrap
```

## Build & Run on Fedora
```bash
cargo run -p preview-app -- /path/to/file.pdf
```

## Tests
```bash
cargo test --workspace --no-default-features  # pure-Rust core tests (versions, PDF cache/dark-mode, GEGL graph, MIME router)
cargo test --workspace                        # full GTK4 / Libadwaita / Poppler / Glycin / GEGL build on Fedora
```
