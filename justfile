prefix := env("PREFIX", "/usr/local")

build:
    cargo build --release --locked

check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test

install:
    install -Dm755 target/release/zestquantum {{prefix}}/bin/zestquantum
    install -Dm644 zestquantum.desktop {{prefix}}/share/applications/zestquantum.desktop

screenshot:
    rm -f images/zestquantum-tiny-skia.png
    ZESTQUANTUM_SCREENSHOT=1 ICED_TEST_BACKEND=tiny-skia cargo test screenshot
