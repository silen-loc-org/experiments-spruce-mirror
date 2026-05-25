# Spruce CLI - Justfile

# List all available recipes
list:
    @just --list

# Install spruce CLI locally from the current directory
install:
    cargo install --path .

# Build the release binary
build:
    cargo build --release

# Run tests
test:
    cargo test

# Run clippy and tests
verify:
    cargo clippy -- -D warnings
    cargo test

# Clean build artifacts
clean:
    cargo clean
    rm -f Dockerfile
