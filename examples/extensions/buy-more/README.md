# Buy more

Ten percent off a product from three units on. [How extensions work](../../../docs/extensions.md).

```sh
rustup target add wasm32-unknown-unknown
cargo test
cargo build --release --target wasm32-unknown-unknown
```

The module is `target/wasm32-unknown-unknown/release/buy_more.wasm`. Lynerrum refuses modules above 1 MB, so build with `--release`.
