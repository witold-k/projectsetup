default: check

build:
    cargo build

test:
    cargo test --all-targets

lint:
    cargo clippy --all-targets -- -D warnings

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

check: fmt-check build lint test

release:
    cargo build --release

install:
    cargo install --path .

clean:
    cargo clean
